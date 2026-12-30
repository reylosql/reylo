//! The demo's statements, each typed by Reylo's engine at compile time. Each attribute fills its
//! module with `Params` (the statement's parameters, with `run`) and `Row` (one row of its result).

use sqlx::PgPool;

/// A left join under `order by`: bob has no posts, so his title is NULL.
#[reylo::sql("select u.name, p.title from users u left join posts p on p.author_id = u.id order by u.name, p.id")]
pub mod names_and_titles {}

/// `count(*)`: exactly one row, never NULL.
#[reylo::sql("select count(*) as n from users")]
pub mod count_users {}

/// `coalesce` of a nullable column and a NOT NULL one: never NULL.
#[reylo::sql("select coalesce(nickname, name) as display from users order by id")]
pub mod display_names {}

#[reylo::sql("select title from posts where author_id = :author order by id")]
pub mod titles_by_author {}

// An equality on the primary key: at most one row. The crate's own methods sit with the query.
#[reylo::sql(r#"
    -- One user, by id.
    select id, name, nickname
    from users
    where id = :id
"#)]
pub mod get_user {
    impl Row {
        pub fn display_name(&self) -> &str {
            self.nickname.as_deref().unwrap_or(&self.name)
        }
    }
}

/// JSON the statement builds, typed field by field.
#[reylo::sql(
    "select jsonb_build_object('id', u.id, 'name', u.name, 'titles', (select coalesce(jsonb_agg(p.title order by p.id), '[]') from posts p where p.author_id = u.id)) as profile from users u where u.id = :id"
)]
pub mod get_profile {}

/// JSON that leaves a key out where its value is null: an Option, None where the key is absent.
#[reylo::sql(
    "select jsonb_strip_nulls(jsonb_build_object('name', u.name, 'nickname', u.nickname, 'draft', (select jsonb_build_object('title', p.title, 'nickname', u.nickname) from posts p where p.author_id = u.id order by p.id limit 1))) as card from users u where u.id = :id"
)]
pub mod user_card {}

/// An array column: Postgres lets any element be NULL, so each is an Option.
#[reylo::sql("select tags from posts order by id")]
pub mod post_tags {}

/// An enum, a timestamptz, a uuid, a numeric and an interval, each its Rust type.
#[reylo::sql("select mood, joined, token, balance, joined - joined as since from users where id = :id")]
pub mod user_details {}

/// An enum parameter, of the enum type the module holds.
#[reylo::sql("select name from users where mood = :mood order by id")]
pub mod users_by_mood {}

/// A write with no `returning`: `run` gives how many rows changed.
#[reylo::sql("update users set nickname = :nickname where id = :id")]
pub mod set_nickname {}

/// A column a CHECK limits to a list of values: an enum of them.
#[reylo::sql("select id, status from posts order by id")]
pub mod post_statuses {}

/// Values the statement names: an enum of each list, which casts into an enum with more values, or
/// into a Postgres enum type that has them all.
#[reylo::sql("select id, case when id = 1 then 'done' else 'todo' end as state, case when id = 1 then 'sad' else 'ok' end as mood from users order by id")]
pub mod planned_states {}

/// A parameter of a column a CHECK limits to three values.
#[reylo::sql("update tasks set state = :state where id = :id")]
pub mod set_task_state {}

/// A column a CHECK lists 200 values for, whose enum casts into the crate's.
#[reylo::sql("select code from codes")]
pub mod all_codes {}

#[reylo::reflect("codes.code")]
pub enum ReflectedCode {}

/// A plain enum of the crate's own, with nothing on it for Reylo: a query's module names it for a
/// column or a parameter, and matches its variants by name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PostStatus {
    Draft,
    Published,
}

/// The crate's enum for a column, the rest of the row as the module types it.
#[reylo::sql("select id, title, status from posts where id = :id")]
pub mod get_post {
    #[derive(Debug)]
    pub struct Row {
        pub status: crate::queries::PostStatus,
    }
}

/// The crate's enum for a parameter.
#[reylo::sql("update posts set status = :status where id = :id")]
pub mod set_post_status {
    pub struct Params {
        pub status: crate::queries::PostStatus,
    }
}

/// The crate's enum for a Postgres enum type, its variants filled in from the database.
#[reylo::reflect("public.mood")]
#[derive(Debug, PartialEq)]
pub enum Mood {}

/// The crate's enum for a column a CHECK lists values for: the database says it is a column.
#[reylo::reflect("posts.status")]
#[derive(Debug, PartialEq)]
pub enum Publication {}

/// The crate's reflected enum for a text parameter a WHERE compares with the column, bound as its label.
#[reylo::sql("select id from posts where status = :status order by id")]
pub mod posts_by_publication {
    pub struct Params {
        pub status: crate::queries::Publication,
    }
}

/// The same for an array of text: each enum bound as its label.
#[reylo::sql("select id from posts where status = any(:statuses) order by id")]
pub mod posts_by_publications {
    pub struct Params {
        pub statuses: Vec<crate::queries::Publication>,
    }
}

// A query enum with a conversion of its own: the codes, not the labels, are bound as text.
impl From<post_statuses::Status> for String {
    fn from(status: post_statuses::Status) -> Self {
        match status {
            post_statuses::Status::Draft => "D".into(),
            post_statuses::Status::Published => "P".into(),
        }
    }
}

#[reylo::sql("select :status::text as code, :statuses::text[] as codes")]
pub mod publication_codes {
    pub struct Params {
        pub status: crate::queries::post_statuses::Status,
        pub statuses: Vec<crate::queries::post_statuses::Status>,
    }
}

/// The crate's own struct as the whole row: the mood cast to the crate's enum.
#[derive(Debug)]
pub struct UserMood {
    pub id: i32,
    pub mood: Option<Mood>,
}

#[reylo::sql("select id, mood from users order by id")]
pub mod user_moods {
    pub use crate::queries::UserMood as Row;
}

// A trait of the crate's own on a generated row, from outside its module.
impl std::fmt::Display for get_user::Row {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "#{} {}", self.id, self.display_name())
    }
}

// Rows held in the crate's own struct, and a function whose signature names them.
#[derive(Debug, serde::Serialize)]
pub struct UserPage {
    pub user: get_user::Row,
    pub titles: Vec<titles_by_author::Row>,
}

pub async fn user_page(pool: &PgPool, id: i32) -> sqlx::Result<Option<UserPage>> {
    let Some(user) = (get_user::Params { id }).run(pool).await? else { return Ok(None) };
    let titles = titles_by_author::Query { author: id }.run(pool).await?;
    Ok(Some(UserPage { user, titles }))
}

/// The geometric types and hstore, each sqlx's own type.
#[reylo::sql("select pin, area, route, outline, reach, edge, axis, attrs from places where id = :id")]
pub mod get_place {}

/// A point and an hstore as parameters.
#[reylo::sql("update places set pin = :pin, attrs = :attrs where id = :id")]
pub mod move_place {}

/// A function that returns nothing, as `()`.
#[reylo::sql("select pg_sleep(0) as slept")]
pub mod nap {}

/// An array parameter: a `Vec` of its element type, none of them NULL.
#[reylo::sql("select id from users where id <> all(:skip::int[]) order by id")]
pub mod users_but {}

/// pgvector's `vector`, read and bound as the crate's own `pgvector::Vector`.
#[reylo::sql("select id, embedding from items order by embedding <-> :near limit 1")]
pub mod nearest_item {}

/// A vector parameter the crate declares itself, bound through the same codec.
#[reylo::sql("select id from items order by embedding <-> :near limit 1")]
pub mod nearest_item_id {
    pub struct Params {
        pub near: pgvector::Vector,
    }
}

/// A vector parameter the crate declares as another type sqlx binds, cast in the statement.
#[reylo::sql("select :near::vector::text as near")]
pub mod vector_text {
    pub struct Params {
        pub near: Vec<f32>,
    }
}

/// An enum type whose name is quoted mixed case, bound and read back.
#[reylo::sql("insert into resources (kind) values (:kind) returning id, kind")]
pub mod insert_resource {}

/// A vector parameter the crate declares under a name of its own, bound through the codec.
#[reylo::sql("select id from items order by embedding <-> :near limit 1")]
pub mod nearest_item_renamed {
    use pgvector::Vector as Embedding;

    pub struct Params {
        pub near: Embedding,
    }
}

/// An array of the quoted enum type, bound and read back.
#[reylo::sql("select :kinds::\"ResourceKind\"[] as kinds")]
pub mod resource_kinds {}

/// Rows, an array of them and an enum of names SQL reserves.
#[reylo::sql("select o as entry, array[o] as entries, o.state from \"order\" o where o.state = :state order by o.id")]
pub mod orders_by_state {}

/// A nullable array of vectors the crate declares, its elements bound through the codec.
#[reylo::sql("select :near::nullable(vector[])::text as shown")]
pub mod vectors_text {
    pub struct Params {
        pub near: Option<Vec<pgvector::Vector>>,
    }
}

/// A vector parameter declared as text, bound as it is.
#[reylo::sql("select :v::vector::text as shown")]
pub mod vector_from_text {
    pub struct Params {
        pub v: String,
    }
}

/// An array of vectors declared with NULL elements, each one bound through the codec.
#[reylo::sql("select array_length(:vs::vector[], 1) as n")]
pub mod count_vectors {
    pub struct Params {
        pub vs: Vec<Option<pgvector::Vector>>,
    }
}

/// A vector parameter beside columns that serde can write: the row derives `Serialize`.
#[reylo::sql("select vector_dims(:v::vector) as dimensions")]
pub mod dimensions {}

/// A vector parameter declared as its values, with no cast: bound through the codec as a vector.
#[reylo::sql("select id from items order by embedding <-> :near limit 1")]
pub mod nearest_item_by_values {
    pub struct Params {
        pub near: Vec<f32>,
    }
}

/// Network and MAC addresses and bit strings, each sqlx's own type, behind reylo's feature for it.
#[reylo::sql("select id, addr, net, mac, flags, mask, nets from hosts where id = :id")]
pub mod get_host {}

/// An inet, a macaddr and a bit string bound.
#[reylo::sql("select id from hosts where addr <<= :within and mac = :mac and flags = :flags")]
pub mod hosts_matching {}

/// A cidr parameter, and an array of them, each bound as a cidr: one with bits set past its prefix
/// is refused, where the server would zero them in a value bound as an inet.
#[reylo::sql("update hosts set net = :net, nets = :nets where id = :id")]
pub mod set_networks {}

/// A cidr parameter the crate declares itself, bound as a cidr too.
#[reylo::sql("select :net::cidr::text as shown")]
pub mod cidr_text {
    pub struct Params {
        pub net: reylo::sqlx::types::ipnetwork::IpNetwork,
    }
}

/// A MAC address beside columns that serde can write: the row derives `Serialize`.
#[reylo::sql("select id, mac from hosts order by id")]
pub mod macs {}

/// pgvector's `halfvec`, read and bound as the crate's own `pgvector::HalfVector`.
#[reylo::sql("select id, half from halves order by half <-> :near limit 1")]
pub mod nearest_half {}

/// A halfvec parameter the crate declares itself, bound through the same codec.
#[reylo::sql("select :near::halfvec::text as shown")]
pub mod halfvec_text {
    pub struct Params {
        pub near: pgvector::HalfVector,
    }
}

/// A nullable array of halfvecs, each bound through the codec.
#[reylo::sql("select :near::nullable(halfvec[])::text as shown")]
pub mod halfvecs_text {}

/// A halfvec parameter declared as text, bound as it is.
#[reylo::sql("select :v::halfvec::text as shown")]
pub mod halfvec_from_text {
    pub struct Params {
        pub v: String,
    }
}

/// A domain over each of them, read as its base type.
#[reylo::sql("select addr, net, mac, flags, mask, half, embedding from domained where id = :id")]
pub mod get_domained {}

/// A domain over each of them, bound as its base type: the cidr one declared a cidr.
#[reylo::sql("update domained set addr = :addr, net = :net, mac = :mac, flags = :flags, mask = :mask, half = :half, embedding = :embedding where id = :id")]
pub mod set_domained {}

/// Arrays of each domain, read by their elements' base types.
#[reylo::sql("select addrs, nets, macs, flags, masks, halves, embeddings from domain_arrays where id = :id")]
pub mod get_domain_arrays {}

/// Arrays of each domain, bound as arrays of their base types: the cidr one declared a cidr[].
#[reylo::sql("update domain_arrays set addrs = :addrs, nets = :nets, macs = :macs, flags = :flags, masks = :masks, halves = :halves, embeddings = :embeddings where id = :id")]
pub mod set_domain_arrays {}

/// A key of the crate's own, which converts into the parameter's type.
#[derive(Clone, Copy)]
pub struct UserId(pub i32);

impl From<UserId> for i64 {
    fn from(id: UserId) -> i64 {
        i64::from(id.0)
    }
}

/// A bigint parameter, the type the module writes.
#[reylo::sql("select :id::int8 + 1 as next")]
pub mod next_id {}

/// The same statement, its parameter declared as the crate's own key: bound as the bigint it converts into.
#[reylo::sql("select :id::int8 + 1 as next")]
pub mod next_user_id {
    pub struct Params {
        pub id: crate::queries::UserId,
    }
}

/// The same statement, its parameter declared as a narrower integer, which converts too.
#[reylo::sql("select :id::int8 + 1 as next")]
pub mod next_small_id {
    pub struct Params {
        pub id: i16,
    }
}

/// A JSON parameter, the type the module writes.
#[reylo::sql("select :doc::jsonb ->> 'name' as name")]
pub mod doc_name {}

/// The same statement, its parameter declared as a struct of the crate's own, bound as the JSON serde writes.
#[reylo::sql("select :doc::jsonb ->> 'name' as name")]
pub mod user_doc_name {
    pub struct Params {
        pub doc: crate::queries::Profile,
    }
}

#[derive(Clone, serde::Serialize)]
pub struct Profile {
    pub name: String,
}

/// Aliases the crate declares parameters as, which bind as the shape the analysis gives the parameter.
pub type Ids = Vec<i32>;
pub type MaybeName = Option<String>;

/// An array parameter declared as an alias of a `Vec`.
#[reylo::sql("select id from users where id = any(:ids::int[]) order by id")]
pub mod users_in {
    pub struct Params {
        pub ids: crate::queries::Ids,
    }
}

/// A nullable parameter declared as an alias of an `Option`, on the text `set_nickname` runs.
#[reylo::sql("update users set nickname = :nickname where id = :id")]
pub mod rename_nickname {
    pub struct Params {
        pub nickname: crate::queries::MaybeName,
    }
}

/// An alias of an array of the crate's own enum, for an array of the Postgres enum type.
pub type Moods = Vec<crate::queries::Mood>;

#[reylo::sql("select id from users where mood = any(:moods) order by id")]
pub mod users_by_moods {
    pub struct Params {
        pub moods: crate::queries::Moods,
    }
}

/// Bulk insert via `::rows(…)`: mixed present/omitted `?` defaults, nullable fields and Postgres enums.
#[reylo::sql("insert into users :users::rows(id int4 not null, name text not null, nickname text, mood mood, balance? numeric(10, 2) not null) returning id, name, nickname, mood, balance")]
pub mod insert_users {}

/// Bulk insert with `?` array and CHECK-constrained defaults.
#[reylo::sql("insert into posts :posts::rows(author_id int4 not null, title text not null, tags? text[] not null, status? text not null) returning id, title, tags, status")]
pub mod insert_posts {}

/// `::rows(…)` in FROM position, named `rows` (avoiding `Row` collision), with bytea, non-finite float,
/// geometric point, timestamptz and typed jsonb.
#[reylo::sql(r#"select r.id, r.raw, r.score, r.pin, r.when_at, r.meta from :rows::rows(id int4 not null, raw bytea not null, score float8 not null, pin point not null, when_at timestamptz not null, meta jsonb('{"type":"object","properties":{"tag":{"type":"string"}},"required":["tag"],"additionalProperties":false}') not null) as r order by r.id"#)]
pub mod read_rows {}

/// Single-row `::row(…)` in FROM position.
#[reylo::sql("select u.id, u.name from :user::row(id int4 not null, name text not null) as u")]
pub mod read_user_row {}

/// `pgvector::Vector` inside `::rows(…)`, serialized through the module's vector wire helper.
#[reylo::sql("select v.id, v.emb from :vectors::rows(id int4 not null, emb vector(3) not null) as v order by v.id")]
pub mod read_vec_rows {}

/// A `::rows(…)` parameter whose struct is supplied by the crate itself.
#[derive(serde::Serialize)]
pub struct CustomUserRow {
    pub id: i32,
    pub name: String,
}

#[reylo::sql("insert into users :users::rows(id int4 not null, name text not null) returning id, name")]
pub mod insert_custom_users {
    pub struct Params {
        pub users: Vec<crate::queries::CustomUserRow>,
    }
}

/// All remaining Postgres types: timetz, built-in & custom ranges, composites, domains,
/// full-text, catalog vectors, contrib extensions (`citext`, `ltree`, `cube`, `earth`), and `sparsevec`.
/// Multiranges are read via `array(select unnest(col))` because sqlx rejects `typtype = 'm'`.
#[reylo::sql("select clock, span, array(select unnest(spans)) as spans, dates, pos, fr, addr, vaddr, addrs, ch, doc, jp, mac8, lsn, i2v, oidv, tsv, tsq, ci, cis, path, lq, ltx, cb, loc, sv from extras where id = :id")]
pub mod get_extras {}

#[reylo::sql("update extras set clock = :clock, span = :span, dates = :dates, pos = :pos, fr = :fr, addr = input.addr, vaddr = input.vaddr, addrs = input.addrs, ch = :ch, doc = :doc, jp = :jp, mac8 = :mac8, lsn = :lsn, i2v = :i2v, oidv = :oidv, tsv = :tsv, tsq = :tsq, ci = :ci, cis = :cis, path = :path, lq = :lq, ltx = :ltx, cb = :cb, loc = :loc, sv = :sv from :input::row(addr mailing_address not null, vaddr verified_address not null, addrs mailing_address[] not null) as input where id = :id")]
pub mod set_extras {}

/// System & transaction metadata types: tid, xid, cid, xid8, regclass, regtype, regnamespace,
/// pg_snapshot, txid_snapshot, and refcursor.
#[reylo::sql("select ctid as tid, xmin as xid, cmin as cid, pg_current_xact_id() as xid8, 'users'::regclass as rel, 'int4'::regtype as typ, 'public'::regnamespace as ns, pg_current_snapshot() as snap, txid_current_snapshot() as tsnap, 'cur1'::refcursor as cur from users where id = 1")]
pub mod get_sys_types {}

/// Parameter round-trip for system/catalog types.
#[reylo::sql("select :tid::tid as tid, :xid::xid as xid, :xid8::xid8 as xid8, :rel::regclass as rel, :snap::pg_snapshot as snap, :cur::refcursor as cur")]
pub mod echo_sys_types {}

/// `timetz` 24:00:00 and `'empty'::int4range` are refused rather than silently corrupted.
#[reylo::sql("select '24:00:00+00'::timetz as t")]
pub mod midnight_timetz {}

#[reylo::sql("select 'empty'::int4range as r")]
pub mod empty_range {}

/// Table whole-row, subquery whole-row (`record`), and array of subquery whole-rows (`_record`).
#[reylo::sql("select u from users u where u.id = :id")]
pub mod whole_user {}

#[reylo::sql("select q as summary from (select id, name, mood from users where id = :id) q")]
pub mod subquery_row {}

#[reylo::sql("select u.id, array(select q from (select id, title from posts where author_id = u.id order by id) q) as posts from users u order by u.id")]
pub mod user_post_records {}

/// Structured `::rows(…)` with ranges, multiranges (bound via JSON text and unnested back),
/// timetz, int2vector, oidvector, ltree and cube.
#[reylo::sql("select r.span, array(select unnest(r.spans)) as spans, r.clock, r.i2v, r.oidv, r.path, r.cb from :rows::rows(span int4range not null, spans int4multirange not null, clock timetz not null, i2v int2vector not null, oidv oidvector not null, path ltree not null, cb cube not null) as r")]
pub mod read_extra_rows {}

#[reylo::sql("select (r.data).at as at from :events::rows(data s not null) as r")]
pub mod event_times {}

#[reylo::sql("select (r.item).details, (r.item).span, (r.item).hours, (r.item).raw, (r.item).score, (r.item).docs from :entries::rows(item event_slot not null) as r")]
pub mod mixed_events {}

/// Case-insensitive `citext` equality: binds via its schema-qualified wrapper so Postgres selects
/// `citext_eq` rather than case-sensitive `texteq`.
#[reylo::sql("select id from extras where ci = :ci")]
pub mod find_extra_by_ci {}

/// Schema-qualified `citext` write/read under an empty `search_path`: must resolve `public.citext`
/// without relying on `search_path`.
#[reylo::sql("update public.extras set ci = :ci where id = :id returning ci")]
pub mod set_extra_ci {}

/// Empty `int2vector` / `oidvector` decode cleanly over binary, while binding an empty vector over
/// binary returns an explicit error because PostgreSQL's binary receivers reject `nitems == 0`.
#[reylo::sql("select ''::int2vector as i2v, ''::oidvector as oidv")]
pub mod empty_vectors {}

#[reylo::sql("select :i2v::int2vector as i2v")]
pub mod echo_int2vector {}

/// `tsvector` with repeated positions normalizes to the highest weight per position.
#[reylo::sql("select :tsv::tsvector as tsv")]
pub mod echo_tsvector {}

/// UUIDs in columns of bytes and of text, which the fields say they are.
#[derive(Debug, PartialEq)]
pub struct Link {
    pub id: sqlx::types::Uuid,
    pub legacy_id: sqlx::types::Uuid,
    pub parent_id: Option<sqlx::types::Uuid>,
}

#[reylo::sql("insert into links (id, legacy_id, parent_id) values (:id, :legacy_id, :parent_id) returning id, legacy_id, parent_id")]
pub mod add_link {
    pub use super::Link as Row;
    pub struct Params {
        pub id: sqlx::types::Uuid,
        pub legacy_id: sqlx::types::Uuid,
    }
}

#[reylo::sql("select id, legacy_id from links")]
pub mod link_ids {
    #[derive(Debug)]
    pub struct Row {
        pub id: sqlx::types::Uuid,
    }
}
