create table projects (id integer primary key, title text, team_id integer references teams(id) on delete cascade);
create table teams (id integer primary key, name text, owner_id integer references users(id) on delete cascade, project_id integer references projects(id) on delete cascade);
create table users (id integer primary key, email text, team_id integer references teams(id) on delete cascade);
