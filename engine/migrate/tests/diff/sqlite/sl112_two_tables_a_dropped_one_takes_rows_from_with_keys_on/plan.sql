-- loses data: projects.team_id
-- loses data: users.team_id
-- loses data: teams
-- a table this migration drops references these: their keys wait for the commit
pragma defer_foreign_keys = on;
create table new_projects (id integer primary key, title text);
create table new_users (id integer primary key, email text);
insert into new_projects (id, title) select id, title from projects;
insert into new_users (id, email) select id, email from users;
-- every row is copied by now, so the old tables are emptied before any is dropped
delete from teams;
delete from users;
delete from projects;
drop table users;
alter table new_users rename to users;
drop table projects;
alter table new_projects rename to projects;
drop table teams;
