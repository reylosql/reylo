-- A test of `p.f` where the row `p` has no column `f` is the call `f(p)`, which a function that
-- isn't strict answers for the NULL row of an outer join's missing side: such a test doesn't prove
-- the joined row exists. `nn(payments)` answers 1 for any row, `fkp(payments)` answers NULL and 1
-- in turn, and `sf(payments)` is strict. `payments` has a column `format`, which shares its name
-- with a built-in function that isn't strict, and a column `label`, which shares its name with a
-- computed field `label(payments)`; an alias's column list can hide either column's name.
create table customers (id int primary key, tier int);
create table orders (id int primary key, customer_id int);
create table payments (id int primary key, customer_id int, format text, label text);
create domain label as text;
insert into customers values (1, 1), (2, null), (3, 3);
insert into orders values (1, 1), (2, 1), (3, 2), (4, 3);
insert into payments values (1, 1, null, null), (2, 2, 'card', 'rent');
create function nn(payments) returns int language plpgsql immutable called on null input as $$ begin return 1; end $$;
create function customer_id(payments) returns int language sql immutable as $$ select 1 $$;
-- A join's ON can see a row of the enclosing query but not a sibling of the join.
-- The call on that row compares two distinct bigint keys equal as float8.
create table bigkeys (id bigint primary key);
insert into bigkeys values (9007199254740992), (9007199254740993);
create schema amounts;
create domain amounts.int8 as float8;
create function customer_id(customers) returns float8 language sql volatile as $$ select 9007199254740992::float8 $$;
create function label(payments) returns text language sql immutable called on null input as $$ select coalesce($1.label, 'none') $$;
create function sf(payments) returns int language sql immutable strict as $$ select 1 $$;
create function fkp(payments) returns int language plpgsql volatile as $$
declare v text := coalesce(current_setting('attack.fkp', true), '');
begin
  perform set_config('attack.fkp', case when v = 'x' then '' else 'x' end, true);
  return case when v = 'x' then 1 end;
end $$;
