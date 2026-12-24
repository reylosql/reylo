-- loses data: accounts.team_id
-- loses data: projects.team_id
-- loses data: teams
drop trigger "on update of projects";
-- a table this migration drops references these: their keys wait for the commit
pragma defer_foreign_keys = on;
create table new_accounts (id integer primary key, email text);
create table new_projects (id integer primary key, title text, seen_at text);
insert into new_accounts (id, email) select id, email from accounts;
insert into new_projects (id, title, seen_at) select id, title, seen_at from projects;
-- every row is copied by now, so the old tables are emptied before any is dropped
delete from teams;
delete from projects;
delete from accounts;
drop table projects;
alter table new_projects rename to projects;
drop table accounts;
alter table new_accounts rename to accounts;
create trigger "on update of projects" after update on projects begin update projects set seen_at = null where id = new.id; end;
drop table teams;
