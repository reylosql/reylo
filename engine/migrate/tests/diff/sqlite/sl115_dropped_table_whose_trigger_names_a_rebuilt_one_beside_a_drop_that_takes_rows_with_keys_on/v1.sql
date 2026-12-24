create table accounts (id integer primary key, email text, team_id integer references teams(id) on delete set null);
create table projects (id integer primary key, title text, team_id integer references teams(id) on delete cascade);
create table teams (id integer primary key, name text, owner_id integer references accounts(id) on delete cascade);
create table sessions (id integer primary key, account_id integer);
create trigger sessions_ai after insert on sessions begin update accounts set email = email where id = new.account_id; end;
create trigger teams_ad after delete on teams begin delete from projects where title = old.name; end;
