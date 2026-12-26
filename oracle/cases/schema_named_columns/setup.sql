-- A column named with its table's schema is the column its table's name alone reads.
create schema app;
create schema old;
create table app.orgs (id int primary key, name text not null, note text, plan text not null check (plan in ('free', 'pro')), paid_at timestamptz, check (plan <> 'pro' or paid_at is not null));
create table old.orgs (id int primary key, name text not null, note text);
create table app.members (org_id int not null, id int not null, email text not null, primary key (org_id, id));
insert into app.orgs values (1, 'a', null, 'free', null), (2, 'b', 'x', 'pro', '2026-01-02'), (3, 'c', null, 'pro', '2026-01-03'), (0, 'd', 'y', 'free', null);
