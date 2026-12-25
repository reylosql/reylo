-- A bytea, inet or cidr key compared with any expression over fixed values: no implicit cast converts
-- those columns but cidr to inet, which loses nothing, so one row at most is equal.
create table tokens (hash bytea primary key, ip inet not null unique, net cidr not null unique, owner int4 not null);
insert into tokens values
  (sha256('a'), '10.0.0.1', '10.0.0.0/8', 1), (sha256('b'), '10.0.0.1/8', '10.0.0.0/16', 1), ('\x', '10.0.0.1/24', '10.0.0.0/24', 2), ('\x00', '::1', '::/0', 2), ('\x0000', '::1/64', '::1/128', 3);
create table grants (org bytea not null, person uuid not null, role text not null, primary key (org, person));
insert into grants values ('\x61', '01234567-89ab-cdef-0123-456789abcdef', 'a'), ('\x61', 'ffffffff-89ab-cdef-0123-456789abcdef', 'b');
-- A type of the user's with an = of its own, as an extension's has: the built-in's over bytea and inet
-- stay the exact matches where the engine names the value's type.
create type box2 as (w int4, h int4);
create function box2_eq(box2, box2) returns bool language sql immutable as $$ select ($1).w * ($1).h = ($2).w * ($2).h $$;
create operator = (leftarg = box2, rightarg = box2, function = box2_eq);
