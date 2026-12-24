-- loses data: accounts.team_id
-- loses data: projects.team_id
-- loses data: teams
-- a table this migration drops references these: their keys wait for the commit
pragma defer_foreign_keys = on;
create table new_accounts (id integer primary key, name text);
create table new_invites (id integer primary key, email text, team_id integer);
create table new_projects (id integer primary key, title text);
create table new_tasks (id integer primary key, title text, project_id integer references new_projects(id) on delete cascade);
insert into new_accounts (id, name) select id, name from accounts;
insert into new_invites (id, email, team_id) select id, email, team_id from invites;
insert into new_projects (id, title) select id, title from projects;
insert into new_tasks (id, title, project_id) select id, title, project_id from tasks;
-- every row is copied by now, so the old tables are emptied before any is dropped
delete from teams;
delete from tasks;
delete from projects;
delete from invites;
delete from accounts;
drop table tasks;
alter table new_tasks rename to tasks;
drop table projects;
alter table new_projects rename to projects;
drop table invites;
alter table new_invites rename to invites;
drop table accounts;
alter table new_accounts rename to accounts;
drop table teams;
