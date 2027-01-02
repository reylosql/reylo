create type mood as enum ('ok', 'sad');
create table note (id int primary key, tenant int not null, body text not null, mood mood not null default 'ok');
insert into note select i, i % 10, 'note ' || i from generate_series(1, 10000) i;
alter table note enable row level security;
create policy tenant on note using (tenant = nullif(current_setting('app.tenant', true), '')::int);
-- The same rows with no policy, and the tables a longer statement joins.
create table person (id int primary key, name text not null, team_id int not null);
create table team (id int primary key, name text not null, org_id int not null);
create table org (id int primary key, name text not null);
create table post (id int primary key, person_id int not null, title text not null, at timestamptz not null default now());
create index on post (person_id);
insert into org select i, 'org ' || i from generate_series(1, 10) i;
insert into team select i, 'team ' || i, 1 + i % 10 from generate_series(1, 100) i;
insert into person select i, 'person ' || i, 1 + i % 100 from generate_series(1, 10000) i;
insert into post select i, 1 + i % 10000, 'post ' || i from generate_series(1, 50000) i;
create role bench_app login;
grant select, insert, update, delete on all tables in schema public to bench_app;
analyze;
