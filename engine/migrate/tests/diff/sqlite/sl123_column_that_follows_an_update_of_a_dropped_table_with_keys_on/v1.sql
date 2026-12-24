create table accounts (id integer primary key, team_id integer references teams(id));
create table teams (id integer primary key, owner_id integer unique references accounts(id) on delete set null, owner_key integer as (owner_id * 10) stored unique);
create table projects (id integer primary key, title text, owner_id integer references teams(owner_id) on update cascade, owner_key integer references teams(owner_key) on update cascade);
