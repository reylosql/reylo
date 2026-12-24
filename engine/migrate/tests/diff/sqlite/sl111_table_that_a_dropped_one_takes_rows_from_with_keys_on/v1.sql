create table accounts (id integer primary key, name text, team_id integer references teams(id) on delete set null);
create table invites (id integer primary key, email text, team_id integer references teams(id) on delete set null);
create table projects (id integer primary key, title text, team_id integer references teams(id) on delete cascade);
create table tasks (id integer primary key, title text, project_id integer references projects(id) on delete cascade);
create table teams (id integer primary key, name text, owner_id integer references accounts(id) on delete cascade);
