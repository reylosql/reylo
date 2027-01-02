//! The statements, each on the driver whose `sql` the program imports.
use super::sql;

#[sql("select body from note where id = :id")]
pub mod read_note {}

#[sql("select body, mood from note where id = :id")]
pub mod read_mood {}

#[sql("select id, name, team_id from person where id = :id")]
pub mod read_person {}

#[sql(
    "select post.id, post.title, person.name as author, team.name as team, org.name as org
     from post join person on person.id = post.person_id join team on team.id = person.team_id join org on org.id = team.org_id
     where person.id = :id and post.title like 'post%' order by post.id desc limit 10"
)]
pub mod read_posts {}
