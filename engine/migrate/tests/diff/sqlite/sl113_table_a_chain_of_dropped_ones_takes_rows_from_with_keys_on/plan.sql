-- loses data: posts.channel_id
-- loses data: channels
-- loses data: teams
-- a table this migration drops references these: their keys wait for the commit
pragma defer_foreign_keys = on;
create table new_posts (id integer primary key, body text, user_id integer references new_users(id));
create table new_users (id integer primary key, email text not null);
insert into new_posts (id, body, user_id) select id, body, user_id from posts;
insert into new_users (id, email) select id, email from users;
-- every row is copied by now, so the old tables are emptied before any is dropped
delete from channels;
delete from teams;
delete from users;
delete from posts;
drop table users;
alter table new_users rename to users;
drop table posts;
alter table new_posts rename to posts;
drop table channels;
drop table teams;
