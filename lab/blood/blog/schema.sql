create extension if not exists vector;
create type user_role as enum ('admin', 'member');
create table users (id bigint generated always as identity primary key, email text not null unique, name text not null, bio text, role user_role not null default 'member', created_at timestamptz not null default now());
create table posts (id bigint generated always as identity primary key, user_id bigint not null references users (id), title text not null, status text not null check (status in ('draft', 'published')), tags text[] not null default '{}', published_at timestamptz);
create table invoices (id bigint primary key, total numeric not null, tax numeric(10, 2), day date not null);
insert into invoices values
  (1, 12345678901234567890.1234567890123456789, 19.99, '2026-02-03'),
  (2, 'NaN', null, '2026-02-03'),
  (3, '-Infinity', null, '2026-02-04'),
  (4, -0.000023000, null, '2026-02-05');
create schema archive;
create table archive.users (id bigint primary key);
create table archive.notes (author_id integer primary key references archive.users (id), note text);
insert into archive.users values (23);
insert into archive.notes values (23, null);
create table samples (
  id uuid primary key, small smallint not null, medium integer not null, real4 real not null, real8 double precision not null, flag boolean not null,
  raw bytea not null, price numeric(10, 2) not null, day date not null, clock time not null, civil timestamp not null, at timestamptz not null,
  roles user_role[] not null, counts integer[] not null, span interval not null, note text,
  settings jsonb not null check (jsonb_typeof(settings) = 'object'), test text not null);
comment on column posts.title is 'What the reader sees first.';
create table blobs (id bigint primary key, raw bytea not null, tags text[] not null, price numeric(10, 2), at timestamptz not null, meta jsonb not null);
create table people (id integer primary key, given text not null, family text not null);
insert into people values (1, 'A', 'B');
create table shapes (id integer primary key, centre point not null, boxes box[] not null, raws bytea[] not null, docs jsonb[] not null default '{}', paid money not null, closes time not null, seen timestamptz not null);
create table notes (id integer primary key, doc jsonb);
create table codes (id integer primary key, short varchar(3) not null, fixed char(3) not null, amount numeric(5, 2) not null, bits bit(3) not null, dims vector(3) not null);
