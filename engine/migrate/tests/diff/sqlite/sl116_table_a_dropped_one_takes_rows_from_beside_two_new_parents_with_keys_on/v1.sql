create table orgs (id integer primary key, name text);
create table plans (id integer primary key, name text);
create table teams (id integer primary key, name text, owner_id integer references users(id) on delete cascade);
create table users (id integer primary key, email text, team_id integer references teams(id) on delete cascade);
