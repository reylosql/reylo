-- A CHECK of the shape `B1 OR … OR col IS NOT NULL` holds `col` to a value in every row the
-- statement's own facts prove each other branch false of: an equality with a literal, a test that
-- the column is not NULL, or a boolean column's truth, in the WHERE or an inner join's ON, or the
-- literal an INSERT writes or an UPDATE sets. A CHECK passes where it is NULL, so a branch the facts
-- leave unknown proves nothing. Only a validated CHECK speaks for the rows a scan reads, and only
-- for a table: not a view's, a materialized view's or a WITH query's rows of the same name.
create table orgs (id int primary key, name text);
create table tokens (
  id int primary key,
  org_id int,
  kind text not null check (kind in ('service', 'user', 'refresh')),
  name text,
  secret text,
  user_id int,
  label varchar(20),
  constraint tokens_name check (kind <> 'service' or name is not null),
  constraint tokens_secret check (secret is not null or kind <> 'service'),
  constraint tokens_user check (kind <> all (array['user', 'refresh']) or user_id is not null),
  constraint tokens_label check (not (kind = 'refresh') or label is not null)
);
insert into orgs values (1, 'a'), (2, null);
insert into tokens values
  (1, 1, 'service', 'svc', 's3cret', null, null),
  (2, 1, 'user', null, null, 7, null),
  (3, 2, 'refresh', null, null, 8, 'r'),
  (4, null, 'user', 'named', null, 9, null);

-- A varchar and an enum discriminator, as the server prints a CHECK on each.
create type plan as enum ('free', 'paid');
create table seats (
  id int primary key,
  tier varchar(10) not null,
  plan plan not null,
  card text,
  invoice text,
  check (tier <> 'gold' or card is not null),
  check (plan <> 'paid' or invoice is not null)
);
insert into seats values (1, 'gold', 'paid', 'c', 'i'), (2, 'basic', 'free', null, null);

-- Boolean, IS NULL and unconditional shapes.
create table members (
  id int primary key,
  active boolean not null,
  verified boolean,
  note text,
  reason text,
  badge text,
  deleted_at timestamptz,
  deleted_by text,
  nick text,
  check (not active or note is not null),
  check (active or reason is not null),
  check (verified is not true or badge is not null),
  check (deleted_at is null or deleted_by is not null),
  check (nick is not null)
);
insert into members values
  (1, true, true, 'n', null, 'b', null, null, 'x'),
  (2, false, null, null, 'r', null, '2024-01-01', 'admin', 'y'),
  (3, false, false, null, 'q', null, null, null, 'z');

-- A CHECK added NOT VALID leaves the rows already there unchecked.
create table drafts (id int primary key, kind text not null, title text);
insert into drafts values (1, 'post', null);
alter table drafts add constraint drafts_title check (kind <> 'post' or title is not null) not valid;

-- A CHECK of a parent marked NO INHERIT says nothing of its child's rows, which a scan reads.
create table events (id int primary key, kind text not null, body text, constraint events_body check (kind <> 'note' or body is not null) no inherit);
create table archived_events () inherits (events);
insert into archived_events values (1, 'note', null);

-- A CHECK whose other branch the statement leaves unknown: `extra` may be NULL.
create table pairs (id int primary key, kind text not null, extra text, value text, check (kind <> 'a' or extra <> 'x' or value is not null));
insert into pairs values (1, 'a', null, null), (2, 'a', 'y', null);

-- A materialized view keeps the rows of its last refresh, and a view's rows are its query's.
create materialized view drafts_snapshot as select * from drafts;
create view service_tokens as select * from tokens;

-- A row trigger may change what the statement wrote before the CHECK reads the row.
create table jobs (id int primary key, kind text not null, owner text, check (kind <> 'owned' or owner is not null));
create function jobs_unown() returns trigger language plpgsql as $$ begin new.kind := 'free'; return new; end $$;
create trigger jobs_unown before insert or update on jobs for each row execute function jobs_unown();
insert into jobs values (1, 'free', null);

-- PostgreSQL 18's NOT ENFORCED checks nothing; before 18 the table has no CHECK at all.
create table notices (id int primary key, kind text not null, body text);
do $$ begin
  if current_setting('server_version_num')::int >= 180000 then
    execute 'alter table notices add constraint notices_body check (kind <> ''x'' or body is not null) not enforced';
  end if;
end $$;
insert into notices values (1, 'x', null);

-- An integer the WHERE equates is no other integer.
create table perks (id int primary key, tier int not null, perk text, check (tier = 0 or perk is not null));
insert into perks values (1, 0, null), (2, 2, 'p');

-- One element's COLLATE is the collation the column is compared with every element under.
create collation ci (provider = icu, locale = 'und-u-ks-level2', deterministic = false);
create table cis (id int primary key, kind text collate ci not null, name text, check (kind not in ('service', 'other' collate "C") or name is not null));
insert into cis values (1, 'SERVICE', null);
