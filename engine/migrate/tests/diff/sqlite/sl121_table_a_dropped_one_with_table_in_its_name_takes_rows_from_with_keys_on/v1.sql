create table accounts (id integer primary key, email text, team_id integer references "table teams"(id) on delete no action on delete set null);
create table projects (id integer primary key, title text, team_id integer references "table teams"(id) on delete restrict on delete cascade);
create table "table teams" (id integer primary key, name text, owner_id integer references accounts(id) on delete cascade);
