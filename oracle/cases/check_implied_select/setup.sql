-- The places a SELECT reads a CHECK's claim through: grouping sets, windows, outer and nested
-- joins, LATERAL, set operations, merged columns, JSON, inheritance.
create table orgs (id int primary key, name text);
create table tokens (
  id int primary key,
  org_id int,
  kind text not null,
  name text,
  constraint tokens_name check (kind <> 'service' or name is not null)
);
insert into orgs values (1, 'a'), (2, null), (3, 'c');
insert into tokens values (1, 1, 'service', 'svc'), (2, 1, 'user', null), (3, 2, 'service', 'two'), (4, null, 'user', 'named');
create table members (id int primary key, nick text, constraint members_nick check (nick is not null));
insert into members values (1, 'x');
create table events (id int primary key, kind text not null, body text, constraint events_body check (kind <> 'note' or body is not null));
create table events_archive () inherits (events);
insert into events_archive values (10, 'note', 'b'), (11, 'other', null);
create table kinds (kind text, org_id int);
insert into kinds values ('service', 99), (null, null);
