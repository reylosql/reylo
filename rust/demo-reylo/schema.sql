-- The demo's schema, with the rows it reads. demo-codegen reads it too.
create extension if not exists hstore;
create extension if not exists vector;
create type mood as enum ('ok', 'sad');
create table users (id int primary key, name text not null, nickname text, mood mood, joined timestamptz not null default now(), token uuid not null default gen_random_uuid(), balance numeric(10, 2) not null default 0);
create table posts (id serial primary key, author_id int not null references users (id), title text not null, tags text[] not null default '{}', status text not null default 'draft' check (status in ('draft', 'published')));
create table tasks (id serial primary key, state text not null default 'todo' check (state in ('todo', 'doing', 'done')));
-- A column a CHECK lists 200 values for, v0 to v199: casting between two of its enums stays within the compiler's default recursion limit.
do $$ begin execute format('create table codes (code text not null check (code in (%s)))', (select string_agg(quote_literal('v' || i), ', ' order by i) from generate_series(0, 199) i)); end $$;
insert into users (id, name, nickname, mood) values (1, 'ada', 'countess', 'ok'), (2, 'bob', null, 'sad');
insert into posts (author_id, title, tags) values (1, 'hello', '{intro}'), (1, 'again', '{intro,null}');
-- The geometric types and hstore, each sqlx's own type.
create table places (id int primary key, pin point not null, area box not null, route path not null, outline polygon not null, reach circle not null, edge lseg not null, axis line not null, attrs hstore not null);
insert into places values (1, '(1.5,-2)', '((3,4),(1,2))', '[(0,0),(1,1)]', '((0,0),(1,0),(0,1))', '<(1,2),3>', '[(0,0),(2,2)]', '{1,-1,0}', 'color => red, size => NULL');
-- pgvector's vectors, as the pgvector crate's Vector.
create table items (id int primary key, embedding vector(3) not null);
insert into items values (1, '[1,2.5,-3]'), (2, '[0,0,1]');
-- An enum type whose name is quoted mixed case, as Prisma writes every enum type.
create type "ResourceKind" as enum ('MOVIE', 'BOOK');
create table resources (id serial primary key, kind "ResourceKind" not null default 'BOOK');
-- Names SQL reserves, which Postgres prints in quotes, a schema's among them.
create schema "user";
create type "user"."check" as enum ('open', 'paid');
create table "order" (id int primary key, state "user"."check" not null);
insert into "order" values (1, 'open'), (2, 'paid');
-- Network and MAC addresses and bit strings, each sqlx's own type, and pgvector's halfvecs.
create table hosts (id int primary key, addr inet not null, net cidr, mac macaddr not null, flags bit(3) not null, mask varbit, nets cidr[] not null default '{}');
insert into hosts values (1, '10.0.0.5/8', '10.0.0.0/8', '08:00:2b:01:02:03', B'101', B'11', '{192.168.0.0/16}'), (2, '::1', null, '00:00:00:00:00:01', B'000', null, '{}');
create table halves (id int primary key, half halfvec(3) not null);
insert into halves values (1, '[1,2.5,-3]'), (2, '[0,0,1]');
-- A domain over each, typed as its base, its own check run by the database.
create domain address as inet check (family(value) = 4);
create domain network as cidr;
create domain hardware as macaddr;
create domain flag_bits as bit(3);
create domain mask_bits as varbit;
create domain half_embedding as halfvec(3);
create domain embedding as vector(3);
create table domained (id int primary key, addr address not null, net network not null, mac hardware not null, flags flag_bits not null, mask mask_bits not null, half half_embedding not null, embedding embedding not null);
insert into domained values (1, '10.0.0.5/8', '10.0.0.0/8', '08:00:2b:01:02:03', B'101', B'11', '[1,2.5,-3]', '[1,2.5,-3]');
-- Arrays of each domain, whose array type has an oid of its own.
create table domain_arrays (id int primary key, addrs address[] not null, nets network[] not null, macs hardware[] not null, flags flag_bits[] not null, masks mask_bits[] not null, halves half_embedding[] not null, embeddings embedding[] not null);
insert into domain_arrays values (1, '{10.0.0.5/8}', '{10.0.0.0/8,192.168.0.0/16}', '{08:00:2b:01:02:03}', '{101}', '{11,0}', '{"[1,2.5,-3]"}', '{"[1,2.5,-3]","[0,0,1]"}');
-- Remaining Postgres types: timetz, ranges, multiranges, composites, full-text, contrib and pgvector sparsevec.
create extension if not exists citext;
create extension if not exists ltree;
create extension if not exists cube;
create extension if not exists earthdistance;
create domain email_addr as text check (position('@' in value) > 1);
create domain pos_range as int4range check (lower(value) >= 0);
create type floatrange as range (subtype = float8, multirange_type_name = floatmultirange);
create type mailing_address as (street varchar(80), zip int4, meta json, email email_addr, mood mood);
-- Its Rust name S must not collide with a serializer's type parameter.
create type s as (at timestamp, label text);
create type clock_span as range (subtype = time);
create type flagged as (flags bit(3), sets bit(3)[], mask varbit);
create type event_slot as (details s, span tsrange, hours clock_span, raw bytea, score float8, docs jsonb[]);
create domain verified_address as mailing_address;
create table extras (
  id int primary key,
  clock timetz not null,
  span int4range not null,
  spans int4multirange not null,
  dates daterange not null,
  date_spans datemultirange not null,
  pos pos_range not null,
  fr floatrange not null,
  fmr floatmultirange not null,
  addr mailing_address not null,
  vaddr verified_address not null,
  addrs mailing_address[] not null,
  ch "char" not null,
  doc xml not null,
  jp jsonpath not null,
  mac8 macaddr8 not null,
  lsn pg_lsn not null,
  i2v int2vector not null,
  oidv oidvector not null,
  tsv tsvector not null,
  tsq tsquery not null,
  ci citext not null,
  cis citext[] not null,
  path ltree not null,
  lq lquery not null,
  ltx ltxtquery not null,
  cb cube not null,
  loc earth not null,
  sv sparsevec(5) not null
);
insert into extras values (
  1,
  '12:34:56.78+02',
  '[1,5)',
  '{[1,3),[5,8]}',
  '[2026-01-01,2026-02-01)',
  '{[2026-01-01,2026-01-10),[2026-02-01,2026-02-05)}',
  '[0,10)',
  '(1.5,3.25]',
  '{[0,1.5),(2.5,4]}',
  row('123 Main St', 94107, '{"floor":2}'::json, 'ada@example.com', 'ok')::mailing_address,
  row('456 Oak Ave', 10001, null, 'bob@example.com', 'sad')::mailing_address,
  array[row('123 Main St', 94107, '{"floor":2}'::json, 'ada@example.com', 'ok')::mailing_address],
  'r',
  '<note>hi</note>',
  '$."a"."b"',
  '08:00:2b:01:02:03:04:05',
  '16/B374D848',
  '1 2 3',
  '23 25',
  'cat:3 fat:2A,4B rat:1,5'::tsvector,
  '(''a'' | ''b'') & ''c'' <-> ''d'''::tsquery,
  'Ada',
  array['Ada'::citext, 'Bob'::citext],
  'Top.Science.Astronomy',
  '*.Astronomy.*',
  'Science & !History',
  '(1,2),(3,4)',
  ll_to_earth(37.7749, -122.4194),
  '{1:1.5,3:-2.5}/5'
);

-- UUIDs an application keeps as bytes and as text, which nothing here says they are.
create table links (id bytea primary key, legacy_id varchar(36) not null, parent_id bytea);

-- A table whose columns another database holds in another order, and a row value that holds one of its rows.
create table contacts (id int primary key, given text not null, family text not null);
create table cards (id int primary key, holder contacts not null);
insert into contacts values (1, 'Ada', 'Lovelace');
insert into cards values (1, (1, 'Ada', 'Lovelace'));
