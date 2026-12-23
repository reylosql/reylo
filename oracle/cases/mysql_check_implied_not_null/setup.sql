-- A CHECK of the shape `B1 OR … OR col IS NOT NULL` holds `col` to a value in every row the WHERE's
-- top-level tests prove each other branch false of: an equality with a literal, a column taken as
-- a truth value, or a test strict in a column. MySQL enforces a CHECK from 8.0.16, and one NOT
-- ENFORCED checks nothing. A CHECK passes where it is NULL, so a branch the WHERE leaves unknown
-- proves nothing, and a parameter's value is unknown.
create table orgs (id int primary key, name varchar(20));
create table tokens (
  id int primary key,
  org_id int,
  kind varchar(10) not null check (kind in ('service', 'user', 'refresh')),
  name varchar(20),
  secret varchar(20),
  user_id int,
  constraint tokens_name check (kind <> 'service' or name is not null),
  constraint tokens_secret check (secret is not null or not (kind = 'service')),
  constraint tokens_user check (kind not in ('user', 'refresh') or user_id is not null)
);
insert into orgs values (1, 'a'), (2, null);
insert into tokens values (1, 1, 'service', 'svc', 's3cret', null), (2, 1, 'user', null, null, 7), (3, 2, 'refresh', null, null, 8), (4, null, 'user', 'named', null, 9);

create table members (
  id int primary key,
  active boolean not null,
  note varchar(20),
  reason varchar(20),
  deleted_at datetime,
  deleted_by varchar(20),
  nick varchar(20),
  check (not active or note is not null),
  check (active or reason is not null),
  check (deleted_at is null or deleted_by is not null),
  check (nick is not null)
);
insert into members values (1, true, 'n', null, null, null, 'x'), (2, false, null, 'r', '2024-01-01', 'admin', 'y'), (3, 2, 'two', null, null, null, 'z');

-- A CHECK NOT ENFORCED holds nothing.
create table drafts (id int primary key, kind varchar(10) not null, title varchar(20), constraint drafts_title check (kind <> 'post' or title is not null) not enforced);
insert into drafts values (1, 'post', null);

-- A CHECK whose other branch the WHERE leaves unknown.
create table pairs (id int primary key, kind varchar(10) not null, extra varchar(10), val varchar(10), check (kind <> 'a' or extra <> 'x' or val is not null));
insert into pairs values (1, 'a', null, null), (2, 'a', 'y', null);

-- A case-insensitive collation equates 'SERVICE' with 'service'; a binary string does not.
create table labels (id int primary key, kind varchar(10) collate utf8mb4_0900_ai_ci not null, tag varchar(10), check (kind <> 'service' or tag is not null));
insert into labels values (1, 'SERVICE', 't');
create view service_tokens as select * from tokens;

-- An integer the WHERE equates is no other integer.
create table perks (id int primary key, tier int not null, perk varchar(10), check (tier = 0 or perk is not null));
insert into perks values (1, 0, null), (2, 2, 'p');

-- One element's COLLATE is the collation the column is compared with every element under.
create table cis (id int primary key, kind varchar(10) collate utf8mb4_0900_ai_ci not null, name varchar(10), check (kind not in ('service', 'other' collate utf8mb4_bin) or name is not null));
insert into cis values (1, 'SERVICE', null);
