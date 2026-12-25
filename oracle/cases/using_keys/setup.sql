-- A USING join compares its columns as the ON it stands for would, and a bare name it merges reads
-- the left side's column (the right side's under a RIGHT JOIN) where both are of one type.
create collation nocase (provider = icu, locale = 'und-u-ks-level2', deterministic = false);
create table teams (org_id int not null, id int not null, name text not null, primary key (org_id, id));
create table stats (org_id int not null, id int not null, seats int not null, primary key (org_id, id));
create table plans (org_id int not null, id int not null, seats int not null, plan text not null, primary key (org_id, id));
create table members (org_id int not null, id int not null, email text not null, primary key (org_id, id, email));
create table prices (amount numeric primary key, label text not null);
create table quotes (id int primary key, amount float8 not null);
create table codes (code text primary key, n int not null);
create table tags (id int primary key, code text collate nocase not null);
create table wide (id bigint primary key, org_id bigint, note text);
create table people (id int primary key, email text not null);
create unique index people_email on people (lower(email));
create table logins (person int primary key, email text not null);
create table seats (org_id int not null, id int not null, state text not null);
create unique index seats_held on seats (org_id, id) where state = 'held';
create view seated as select t.org_id, t.id, t.name, s.seats from teams t join stats s using (org_id, id);
