-- The demo's schema, with the rows it reads.
create type mood as enum ('ok', 'sad');
create type "ResourceKind" as enum ('MOVIE', 'BOOK');
create domain email as text check (value like '%@%');
-- What values.rs writes and reads back: types no crate has, a range and a composite of the schema's own.
create extension hstore; create extension vector; create extension citext; create extension ltree; create extension cube;
create type floatrange as range (subtype = float8, multirange_type_name = floatmultirange);
create type mailing_address as (street varchar(80), zip int4, meta json, mood mood, tags text[]);
create table things (
  id int primary key, small int2 not null, big int8 not null, ratio float8 not null, single float4 not null, live bool not null,
  name text not null, code varchar(8) not null, fixed char(4) not null, note text, raw bytea not null, token uuid not null,
  mood mood not null, moods mood[] not null, kind "ResourceKind", status text not null check (status in ('draft', 'live')),
  tags text[] not null, counts int4[] not null, contact email not null, contacts email[] not null, doc jsonb not null, plain json not null,
  at timestamptz not null default '2026-01-01'
);
insert into things values
  (1, 2, 9007199254740993, 1.5, 0.25, true, 'ada', 'a1', 'ab', null, '\x00ff', '00000000-0000-0000-0000-000000000001', 'ok', '{ok,sad}', 'BOOK', 'draft', '{x,null}', '{1,2}', 'a@x', '{a@x,b@y}', '{"n": 1}', '[1]'),
  (2, 3, 4, 2.5, 0.5, false, 'bob', 'b2', 'cd', 'hi', '\x', '00000000-0000-0000-0000-000000000002', 'sad', '{}', null, 'live', '{}', '{}', 'b@x', '{}', '{}', '{}');
create table contacts (id int primary key, given text not null, family text not null);
insert into contacts values (1, 'Ada', 'Lovelace');
-- The docs' own tables.
create type user_role as enum ('admin', 'member');
create table users (id int primary key, name text not null, email text, role user_role not null);
create table posts (id int primary key, user_id int not null references users (id), title text not null);
insert into users values (1, 'ada', 'ada@example.com', 'admin'), (2, 'bob', null, 'member');
insert into posts values (1, 1, 'First'), (2, 1, 'Second');
-- Each tenant's notes, which the app's role sees only as the tenant it names.
create table note (id int primary key, tenant int not null, body text not null);
insert into note values (1, 7, 'seven''s'), (2, 8, 'eight''s');
create table audit (tenant int not null, line text not null);
alter table note enable row level security;
alter table audit enable row level security;
create policy tenant on note using (tenant = nullif(current_setting('app.tenant', true), '')::int);
create policy tenant on audit using (true) with check (true);
create role demo_app login;
grant select, insert on note, audit, things to demo_app;
