create table accounts (id integer primary key, team_id integer references teams(id));
create table teams (id integer primary key, owner_id integer unique references accounts(id) on delete set null);
create table projects (id integer primary key, title text, owner_id integer references teams(owner_id) on update cascade);
