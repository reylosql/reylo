create table departments (id integer primary key, name text, org_id integer references organizations(id) on delete cascade, lead_id integer references users(id));
create table organizations (id integer primary key, name text, owner_id integer references users(id));
create table users (id integer primary key, name text, org_id integer references organizations(id) on delete cascade, department_id integer references departments(id));
create table logs (id integer primary key, user_id integer, note text);
create trigger users_ad after delete on users begin delete from logs where user_id = old.id; end;
