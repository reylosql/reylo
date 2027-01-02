//! Forty queries, in five shapes.
use super::sql;

#[sql("select id, name, team_id from person where id = :id and 0 = 0")]
pub mod person_0 {}

#[sql("select post.id, post.title, person.name as author from post join person on person.id = post.person_id where person.id = :id and post.title like :title and 0 = 0")]
pub mod posts_0 {}

#[sql("select id, body, mood from note where mood = :mood and id = any(:ids) and 0 = 0")]
pub mod moods_0 {}

#[sql("select json_build_object('id', id, 'name', name, 'team', team_id) as person, array_agg(name) over () as names from person where team_id = :team_id and 0 = 0")]
pub mod built_0 {}

#[sql("update person set name = :name where id = :id and 0 = 0")]
pub mod write_0 {}

#[sql("select id, name, team_id from person where id = :id and 1 = 1")]
pub mod person_1 {}

#[sql("select post.id, post.title, person.name as author from post join person on person.id = post.person_id where person.id = :id and post.title like :title and 1 = 1")]
pub mod posts_1 {}

#[sql("select id, body, mood from note where mood = :mood and id = any(:ids) and 1 = 1")]
pub mod moods_1 {}

#[sql("select json_build_object('id', id, 'name', name, 'team', team_id) as person, array_agg(name) over () as names from person where team_id = :team_id and 1 = 1")]
pub mod built_1 {}

#[sql("update person set name = :name where id = :id and 1 = 1")]
pub mod write_1 {}

#[sql("select id, name, team_id from person where id = :id and 2 = 2")]
pub mod person_2 {}

#[sql("select post.id, post.title, person.name as author from post join person on person.id = post.person_id where person.id = :id and post.title like :title and 2 = 2")]
pub mod posts_2 {}

#[sql("select id, body, mood from note where mood = :mood and id = any(:ids) and 2 = 2")]
pub mod moods_2 {}

#[sql("select json_build_object('id', id, 'name', name, 'team', team_id) as person, array_agg(name) over () as names from person where team_id = :team_id and 2 = 2")]
pub mod built_2 {}

#[sql("update person set name = :name where id = :id and 2 = 2")]
pub mod write_2 {}

#[sql("select id, name, team_id from person where id = :id and 3 = 3")]
pub mod person_3 {}

#[sql("select post.id, post.title, person.name as author from post join person on person.id = post.person_id where person.id = :id and post.title like :title and 3 = 3")]
pub mod posts_3 {}

#[sql("select id, body, mood from note where mood = :mood and id = any(:ids) and 3 = 3")]
pub mod moods_3 {}

#[sql("select json_build_object('id', id, 'name', name, 'team', team_id) as person, array_agg(name) over () as names from person where team_id = :team_id and 3 = 3")]
pub mod built_3 {}

#[sql("update person set name = :name where id = :id and 3 = 3")]
pub mod write_3 {}

#[sql("select id, name, team_id from person where id = :id and 4 = 4")]
pub mod person_4 {}

#[sql("select post.id, post.title, person.name as author from post join person on person.id = post.person_id where person.id = :id and post.title like :title and 4 = 4")]
pub mod posts_4 {}

#[sql("select id, body, mood from note where mood = :mood and id = any(:ids) and 4 = 4")]
pub mod moods_4 {}

#[sql("select json_build_object('id', id, 'name', name, 'team', team_id) as person, array_agg(name) over () as names from person where team_id = :team_id and 4 = 4")]
pub mod built_4 {}

#[sql("update person set name = :name where id = :id and 4 = 4")]
pub mod write_4 {}

#[sql("select id, name, team_id from person where id = :id and 5 = 5")]
pub mod person_5 {}

#[sql("select post.id, post.title, person.name as author from post join person on person.id = post.person_id where person.id = :id and post.title like :title and 5 = 5")]
pub mod posts_5 {}

#[sql("select id, body, mood from note where mood = :mood and id = any(:ids) and 5 = 5")]
pub mod moods_5 {}

#[sql("select json_build_object('id', id, 'name', name, 'team', team_id) as person, array_agg(name) over () as names from person where team_id = :team_id and 5 = 5")]
pub mod built_5 {}

#[sql("update person set name = :name where id = :id and 5 = 5")]
pub mod write_5 {}

#[sql("select id, name, team_id from person where id = :id and 6 = 6")]
pub mod person_6 {}

#[sql("select post.id, post.title, person.name as author from post join person on person.id = post.person_id where person.id = :id and post.title like :title and 6 = 6")]
pub mod posts_6 {}

#[sql("select id, body, mood from note where mood = :mood and id = any(:ids) and 6 = 6")]
pub mod moods_6 {}

#[sql("select json_build_object('id', id, 'name', name, 'team', team_id) as person, array_agg(name) over () as names from person where team_id = :team_id and 6 = 6")]
pub mod built_6 {}

#[sql("update person set name = :name where id = :id and 6 = 6")]
pub mod write_6 {}

#[sql("select id, name, team_id from person where id = :id and 7 = 7")]
pub mod person_7 {}

#[sql("select post.id, post.title, person.name as author from post join person on person.id = post.person_id where person.id = :id and post.title like :title and 7 = 7")]
pub mod posts_7 {}

#[sql("select id, body, mood from note where mood = :mood and id = any(:ids) and 7 = 7")]
pub mod moods_7 {}

#[sql("select json_build_object('id', id, 'name', name, 'team', team_id) as person, array_agg(name) over () as names from person where team_id = :team_id and 7 = 7")]
pub mod built_7 {}

#[sql("update person set name = :name where id = :id and 7 = 7")]
pub mod write_7 {}
