-- loses data: people.team_id
-- loses data: projects.team_id
-- loses data: memberships
-- loses data: teams
drop trigger memberships_ai;
drop view active;
create table new_badges (id integer primary key, name text not null);
insert into new_badges (id, name) select id, name from badges;
drop table badges;
alter table new_badges rename to badges;
-- a table this migration drops references these: their keys wait for the commit
pragma defer_foreign_keys = on;
create table new_people (id integer primary key, email text);
create table new_projects (id integer primary key, title text);
insert into new_people (id, email) select id, email from people;
insert into new_projects (id, title) select id, title from projects;
-- every row is copied by now, so the old tables are emptied before any is dropped
delete from memberships;
delete from teams;
delete from projects;
delete from people;
drop table projects;
alter table new_projects rename to projects;
drop table people;
alter table new_people rename to people;
drop table memberships;
drop table teams;
