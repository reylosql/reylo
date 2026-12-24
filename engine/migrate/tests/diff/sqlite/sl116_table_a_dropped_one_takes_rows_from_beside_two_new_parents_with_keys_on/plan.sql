-- loses data: users.team_id
-- loses data: teams
-- a table this migration drops references these: their keys wait for the commit
pragma defer_foreign_keys = on;
create table new_orgs (id integer primary key, name text not null);
create table new_plans (id integer primary key, name text not null);
create table new_users (id integer primary key, email text, org_id integer references new_orgs(id), plan_id integer references new_plans(id));
insert into new_orgs (id, name) select id, name from orgs;
insert into new_plans (id, name) select id, name from plans;
insert into new_users (id, email) select id, email from users;
-- every row is copied by now, so the old tables are emptied before any is dropped
delete from teams;
delete from plans;
delete from users;
delete from orgs;
drop table plans;
alter table new_plans rename to plans;
drop table users;
alter table new_users rename to users;
drop table orgs;
alter table new_orgs rename to orgs;
drop table teams;
