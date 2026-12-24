create table accounts (id integer primary key, name text);
create table invites (id integer primary key, email text, team_id integer);
create table projects (id integer primary key, title text);
create table tasks (id integer primary key, title text, project_id integer references projects(id) on delete cascade);
