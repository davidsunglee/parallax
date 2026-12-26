use parallax::BuildError;
use parallax::prelude::*;

pub mod archive {
    use parallax::prelude::*;

    #[derive(Entity)]
    #[parallax(namespace = "archive", table = "archive_shared")]
    pub struct SharedVariant {
        #[parallax(primary_key)]
        pub id: i64,
        #[parallax(max_length = 64)]
        pub archive_label: String,
    }
}

pub mod catalog {
    use parallax::prelude::*;

    #[derive(Entity)]
    #[parallax(namespace = "catalog", table = "catalog_shared")]
    pub struct SharedVariant {
        #[parallax(primary_key)]
        pub id: i64,
        #[parallax(max_length = 64)]
        pub catalog_label: String,
    }
}

#[derive(Entity)]
#[parallax(namespace = "parallax.compatibility", table = "register")]
#[parallax(many_to_one(shared_variant: archive::SharedVariant, name = "variant", join(variant_id = id)))]
pub struct Register {
    #[parallax(primary_key)]
    pub id: i64,
    pub variant_id: i64,
}

pub fn model() -> Result<TypedModel, BuildError> {
    TypedModel::builder()
        .entity::<Register>()
        .entity::<archive::SharedVariant>()
        .entity::<catalog::SharedVariant>()
        .build()
}
