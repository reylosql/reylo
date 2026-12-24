create table users (id integer primary key, name text, team_id integer references teams(id));
create table teams (id integer primary key, name text, owner_id integer references users(id));
