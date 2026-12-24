-- these tables reference each other, so no order fills them: their keys wait for the commit
pragma defer_foreign_keys = on;
create table new_users (id integer primary key, name text not null, org_id integer references new_organizations(id) on delete cascade, department_id integer references new_departments(id));
create table new_organizations (id integer primary key, name text, owner_id integer references new_users(id));
create table new_departments (id integer primary key, name text, org_id integer references new_organizations(id) on delete cascade, lead_id integer references new_users(id));
insert into new_users (id, name, org_id, department_id) select id, name, org_id, department_id from users;
insert into new_organizations (id, name, owner_id) select id, name, owner_id from organizations;
insert into new_departments (id, name, org_id, lead_id) select id, name, org_id, lead_id from departments;
drop table departments;
drop table users;
drop table organizations;
alter table new_users rename to users;
alter table new_organizations rename to organizations;
alter table new_departments rename to departments;
