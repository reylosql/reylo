create table badges (id integer primary key, name text);
create table people (id integer primary key, email text, team_id integer references teams(id) on delete set null);
create table projects (id integer primary key, title text, team_id integer references teams(id) on delete cascade);
create table teams (id integer primary key, name text, owner_id integer references people(id) on delete cascade);
create table memberships (id integer primary key, person_id integer references people(id));
create view active as select id from people;
create trigger memberships_ai after insert on memberships begin update badges set name = name where id in (select id from active); end;
