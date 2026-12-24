-- loses data: accounts.team_id
-- loses data: teams
-- a table this migration drops references these: their keys wait for the commit
pragma defer_foreign_keys = on;
create table new_accounts (id integer primary key);
create table new_projects (id integer primary key, title text, owner_id integer, owner_key integer);
insert into new_accounts (id) select id from accounts;
insert into new_projects (id, title, owner_id, owner_key) select id, title, owner_id, owner_key from projects;
-- every row is copied by now, so the old tables are emptied before any is dropped
delete from teams;
delete from projects;
delete from accounts;
drop table projects;
alter table new_projects rename to projects;
drop table accounts;
alter table new_accounts rename to accounts;
drop table teams;
