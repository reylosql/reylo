create table users (id integer primary key, name text, team_id integer references teams(id));
create table teams (id integer primary key, name text, org_id integer references orgs(id), owner_id integer references users(id), sponsor_id integer references users(id) on delete cascade);
create table orgs (id integer primary key, name text);
create view summary as select 'teams' as category;
