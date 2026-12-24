create table orgs (id integer primary key, name text not null);
create table plans (id integer primary key, name text not null);
create table users (id integer primary key, email text, org_id integer references orgs(id), plan_id integer references plans(id));
