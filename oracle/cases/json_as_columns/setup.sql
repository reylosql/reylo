-- A value inside a document is of the type the same expression has as a column: one value a WHERE leaves
-- of a list, a constant past 2^53, a document inside a whole row, and a type whose casts to JSON Postgres
-- writes no value through. It writes one through a cast to json alone, with a function, of a type that is
-- no row's.
create type mood as enum ('low', 'high');
create function mood_jsonb(mood) returns jsonb language sql immutable as $$ select '9'::jsonb $$;
create cast (mood as jsonb) with function mood_jsonb(mood);
create type size as enum ('s', 'l');
create cast (size as json) with inout;
create type shade as enum ('dark', 'light');
create function shade_json(shade) returns json language sql immutable as $$ select '7'::json $$;
create cast (shade as json) with function shade_json(shade);
create type spot as (n bigint, at timestamptz);
create function spot_json(spot) returns json language sql immutable as $$ select '"cast"'::json $$;
create cast (spot as json) with function spot_json(spot);
create table users (id bigint primary key, name text not null, plan text not null check (plan in ('free', 'paid', 'trial')), feeling mood not null, fits size, tint shade not null, home spot);
create table orders (id bigint primary key, user_id bigint not null references users (id), total numeric(20, 2) not null, placed_at timestamptz not null);
insert into users values (9007199254740993, 'Ada', 'free', 'low', 's', 'dark', row(9007199254740993, '2026-10-20 08:00:00+00')), (2, 'Grace', 'paid', 'high', null, 'light', null);
insert into orders values (9007199254740995, 9007199254740993, 123456789012345678.90, '2026-10-20 08:00:00+00'), (2, 2, 1.50, '2026-10-21 08:00:00+00');
