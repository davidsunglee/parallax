use parallax::{DomainModel, ModelSelection, ServingModel, TypedModel};

fn publish(
    serving: &ServingModel<TypedModel>,
    descriptor: ModelSelection<DomainModel>,
    expected: &ModelSelection<TypedModel>,
) -> Result<(), parallax::Error> {
    serving.publish(descriptor, expected)
}

fn main() {}
