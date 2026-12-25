-- A database's own implicit cast from a key's type, by a function or through its text, may lose what
-- tells two keys apart. Each pair of rows is one value under the cast from its column. A value of the
-- key's own type still finds one row, and one whose type the engine cannot name may be compared
-- through the cast, with both.
create table keyed (id int4 primary key, small int2 not null unique, code text not null unique, born date not null unique, ref uuid not null unique, big bool not null unique, bits text not null unique, mask varbit not null unique);
insert into keyed values
  (1, 1, '01', '2020-01-01', '00000000-0000-0000-0000-000000000001', true, 'x1', b'01'),
  (2, 2, '1', '2020-01-02', '00000000-0000-0000-0000-000000000002', false, '0001', b'1');
create cast (text as int4) with inout as implicit;
create cast (text as bit) with inout as implicit;
create function year_of(date) returns int4 language sql immutable strict as $$ select extract(year from $1)::int4 $$;
create cast (date as int4) with function year_of(date) as implicit;
create function weeks_of(int4) returns interval language sql immutable strict as $$ select make_interval(weeks => $1 / 7) $$;
create cast (int4 as interval) with function weeks_of(int4) as implicit;
create function weeks_of(int2) returns interval language sql immutable strict as $$ select make_interval(weeks => $1 / 7) $$;
create cast (int2 as interval) with function weeks_of(int2) as implicit;
create function start_of(uuid) returns text language sql immutable strict as $$ select left(encode(uuid_send($1), 'hex'), 8) $$;
create cast (uuid as text) with function start_of(uuid) as implicit;
create function weeks_of(bool) returns interval language sql immutable strict as $$ select make_interval(weeks => 0) $$;
create cast (bool as interval) with function weeks_of(bool) as implicit;
-- A cast function that gives each call another value, which a parameter of its type runs for each row.
create type turn as enum ('next');
create sequence turns;
create function turn_of(turn) returns text language sql volatile strict as $$ select case nextval('turns') % 2 when 1 then '01' else '1' end $$;
create cast (turn as text) with function turn_of(turn);
