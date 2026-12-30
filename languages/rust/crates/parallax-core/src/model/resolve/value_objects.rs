//! Value object shapes: each declaration made a shape once, and the field
//! collisions inside every occurrence.

use std::any::TypeId;
use std::collections::HashMap;

use super::{ResolutionIssue, collisions};
use crate::model::domain_model::{
    EntityData, NestedValueObjectData, ShapeData, ShapeId, ValueObjectData,
};
use crate::model::identity::Name;
use crate::model::issue::ModelElement;
use crate::model::value_object::{
    ValueObjectDeclaration, ValueObjectOccurrence, ValueObjectSource,
};

/// The shapes of every entity's occurrences, and the value objects each entity
/// holds, naming their shapes. A derived type is declared the first time an
/// occurrence names it, so a type that contains itself ends as a shape that
/// names itself. A descriptor's shapes form a tree as deep as its document,
/// and a worklist builds them without recursion either way.
pub(super) fn interned(
    occurrences: Vec<Vec<ValueObjectOccurrence>>,
) -> (Vec<ShapeData>, Vec<Vec<ValueObjectData>>) {
    let mut shapes = Shapes::default();
    let value_objects = occurrences
        .into_iter()
        .map(|occurrences| {
            occurrences
                .into_iter()
                .map(|occurrence| ValueObjectData {
                    shape: shapes.intern(occurrence.source),
                    name: occurrence.name,
                    column: occurrence.column,
                    multiplicity: occurrence.multiplicity,
                    nullable: occurrence.nullable,
                })
                .collect()
        })
        .collect();
    (shapes.built(), value_objects)
}

#[derive(Default)]
struct Shapes {
    declared: Vec<ShapeData>,
    typed: HashMap<TypeId, ShapeId>,
    /// Declared shapes whose nested occurrences have not been interned yet.
    pending: Vec<(ShapeId, ValueObjectDeclaration)>,
}

impl Shapes {
    fn intern(&mut self, source: ValueObjectSource) -> ShapeId {
        match source {
            ValueObjectSource::Inline(declaration) => self.declare(*declaration),
            ValueObjectSource::Type { key, declare } => {
                if let Some(&id) = self.typed.get(&key) {
                    id
                } else {
                    let id = self.declare(declare());
                    self.typed.insert(key, id);
                    id
                }
            }
        }
    }

    fn declare(&mut self, declaration: ValueObjectDeclaration) -> ShapeId {
        let id = ShapeId(self.declared.len());
        self.declared.push(ShapeData::default());
        self.pending.push((id, declaration));
        id
    }

    fn built(mut self) -> Vec<ShapeData> {
        while let Some((id, declaration)) = self.pending.pop() {
            let nested: Vec<NestedValueObjectData> = declaration
                .nested
                .into_iter()
                .map(|nested| NestedValueObjectData {
                    shape: self.intern(nested.source),
                    name: nested.name,
                    multiplicity: nested.multiplicity,
                    nullable: nested.nullable,
                })
                .collect();
            self.declared[id.0] = ShapeData {
                attribute_by_name: by_name(declaration.attributes.iter().map(|a| &a.name)),
                nested_by_name: by_name(
                    nested
                        .iter()
                        .map(|nested: &NestedValueObjectData| &nested.name),
                ),
                attributes: declaration.attributes,
                nested,
            };
        }
        self.declared
    }
}

fn by_name<'n>(names: impl Iterator<Item = &'n Name>) -> HashMap<Name, usize> {
    names
        .enumerate()
        .map(|(position, name)| (name.clone(), position))
        .collect()
}

/// An occurrence still to be judged: its path from the entity, its shape,
/// and the shapes of the occurrences that enclose it.
struct Pending {
    path: Vec<Name>,
    shape: ShapeId,
    enclosing: Vec<ShapeId>,
}

/// The name collisions inside each of the entity's occurrences, at every
/// path below it: a scalar and a nested occurrence share one namespace in a
/// shape. A shape that already encloses its own occurrence closes a
/// containment cycle, which the Value Object Rule Set reports, so the walk
/// does not enter it again.
pub(super) fn collisions_in(entity: &EntityData, shapes: &[ShapeData]) -> Vec<ResolutionIssue> {
    let identity = &entity.identity;
    let mut pending: Vec<Pending> = entity
        .declared_value_objects
        .iter()
        .map(|value_object| Pending {
            path: vec![value_object.name.clone()],
            shape: value_object.shape,
            enclosing: Vec::new(),
        })
        .collect();
    let mut issues = Vec::new();
    while let Some(Pending {
        path,
        shape,
        enclosing,
    }) = pending.pop()
    {
        if enclosing.contains(&shape) {
            continue;
        }
        let data = &shapes[shape.0];
        let nested_path = |name: &Name| path.iter().cloned().chain([name.clone()]).collect();
        let fields = data
            .attributes
            .iter()
            .map(|attribute| {
                (
                    &attribute.name,
                    ModelElement::ValueObjectAttribute(
                        identity.clone(),
                        path.clone(),
                        attribute.name.clone(),
                    ),
                )
            })
            .chain(data.nested.iter().map(|nested| {
                (
                    &nested.name,
                    ModelElement::ValueObject(identity.clone(), nested_path(&nested.name)),
                )
            }));
        issues.extend(collisions(fields));
        let below: Vec<ShapeId> = enclosing.iter().copied().chain([shape]).collect();
        pending.extend(data.nested.iter().map(|nested| Pending {
            path: nested_path(&nested.name),
            shape: nested.shape,
            enclosing: below.clone(),
        }));
    }
    issues
}
