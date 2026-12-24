create table accounts (id integer primary key, email text, team_id integer references teams(id) on delete set null);
create table projects (id integer primary key, title text, seen_at text, team_id integer references teams(id) on delete set null);
create table teams (id integer primary key, name text, owner_id integer references accounts(id) on delete cascade);
create trigger "on update of projects" after update on projects begin update projects set seen_at = null where id = new.id; end;
