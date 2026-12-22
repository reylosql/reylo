-- The kinds a CHECK's comparison now reads: an ENUM and a SET as strings, a BOOLEAN and an
-- unsigned BIGINT as integers, a TEXT; each with a row the CHECK lets through.
create table ek (id int primary key, e enum('a', 'b', 'service') not null, s set('x', 'y') not null, t text not null, flag boolean not null, u bigint unsigned not null,
  n1 varchar(10), n2 varchar(10), n3 varchar(10), n4 varchar(10), n5 varchar(10),
  check (e <> 'service' or n1 is not null), check (s <> 'x,y' or n2 is not null), check (t <> 'service' or n3 is not null), check (not flag or n4 is not null), check (u <> 18446744073709551615 or n5 is not null));
insert into ek values (1, 'a', 'x', 'other', false, 1, null, null, null, null, null);
insert into ek values (2, 'service', 'y,x', 'service', true, 18446744073709551615, 'n', 'n', 'n', 'n', 'n');
insert into ek values (3, 3, 'x', 'SERVICE ', 2, 0, 'n', null, 'n', 'n', null);
