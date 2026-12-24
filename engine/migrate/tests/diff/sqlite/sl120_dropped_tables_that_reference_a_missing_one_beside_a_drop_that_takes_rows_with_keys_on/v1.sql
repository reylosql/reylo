create table accounts (id integer primary key, email text, team_id integer references teams(id) on delete set null);
create table projects (id integer primary key, title text, team_id integer references teams(id) on delete cascade);
create table teams (id integer primary key, name text, owner_id integer references accounts(id) on delete cascade);
create table notes (id integer primary key, archive_id integer references archives(id), team_id integer references teams(id) on delete cascade);
create table pins (id integer primary key, archive_id integer references archives(id), project_id integer references projects(id));
