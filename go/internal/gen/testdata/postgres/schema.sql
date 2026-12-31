create type user_role as enum ('admin', 'member');
create table users (
  id bigint generated always as identity primary key,
  email text not null unique,
  name text not null,
  bio text,
  role user_role not null default 'member',
  created_at timestamptz not null default now(),
  avatar bytea,
  tags text[] not null default '{new}'
);
comment on column users.bio is 'Shown on the profile page';
create table posts (
  id bigint generated always as identity primary key,
  user_id bigint not null references users(id),
  title text not null,
  status text not null check (status in ('draft', 'published')),
  tags text[] not null default '{}',
  score real,
  published_at timestamptz
);
create table invoices (
  id uuid primary key,
  total numeric(20, 2) not null,
  discount numeric,
  parts numeric[] not null default '{}',
  due date not null,
  paid date,
  sent_at timestamp not null,
  seen_at timestamptz not null,
  opens time,
  term interval not null,
  grace interval,
  ip inet not null,
  net cidr
);
create extension vector;
create type mood as enum ('sad', 'ok, "fine"', 'NULL');
create type geo as (lat double precision, lng double precision);
create type address as (
  street text,
  zip varchar(10),
  moods mood[],
  at geo,
  seen timestamptz,
  since date,
  balance numeric,
  photo bytea,
  meta jsonb,
  notes jsonb[],
  ref uuid,
  stay interval,
  ip inet,
  visits int[],
  mac macaddr,
  checked timestamp
);
create domain email as text check (value like '%@%');
create domain known_address as address;
create domain billing_address as known_address;
create domain code as varchar(4);
create type shelf as (spot varchar(4), codes code[]);
create table customers (
  id bigint primary key,
  home address not null,
  other address,
  past address[] not null default '{}',
  moods mood[] not null,
  wishes mood[],
  embedding vector(3) not null,
  half halfvec(3),
  docs jsonb[] not null default '{}',
  stays interval[] not null default '{}',
  mac macaddr,
  macs macaddr8[],
  emails email[] not null default '{}'
);
create table bookings (
  id bigint primary key,
  during tstzrange not null,
  days daterange,
  free nummultirange not null default '{}',
  seats int4range[] not null default '{}',
  price money not null,
  extras money[] not null default '{}',
  opens timetz
);
create type reading as (level numeric(4,1), taken timestamptz(0));
create table readings (
  id int primary key,
  total numeric(6, 2) not null,
  at timestamp(3) not null,
  seen timestamptz(0) not null,
  opens time(2) not null,
  stay interval(1) not null,
  levels numeric(4, 1)[] not null,
  days timestamp(0)[] not null,
  first reading not null,
  rest reading[] not null
);
