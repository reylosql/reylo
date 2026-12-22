-- PostgreSQL 18's RETURNING old.* reads the row before the write: an INSERT's is all NULL, and an
-- UPDATE's is the row the CHECK held before the SET, not the one it holds after.
create table tk (
  id int primary key,
  kind text not null,
  name text,
  secret text default 'dflt',
  constraint tk_name check (kind <> 'service' or name is not null),
  constraint tk_secret check (kind <> 'service' or secret is not null)
);
insert into tk values (1, 'user', null, null), (2, 'service', 'n', 's'), (3, 'user', null, null);
