create table departments (id integer primary key, name text, org_id integer references organizations(id) on delete cascade, lead_id integer references users(id));
create table organizations (id integer primary key, name text, owner_id integer references users(id));
create table users (id integer primary key, name text not null, org_id integer references organizations(id) on delete cascade, department_id integer references departments(id));
