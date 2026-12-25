-- A boolean conjunct equates its column with true, and an inner join's ON meets a partial index's predicate as the WHERE does.
create table did (id int primary key, is_default_outbound boolean not null default false, is_enabled boolean not null default true);
create unique index did_default on did (is_default_outbound) where is_default_outbound;
create table ext (id uuid primary key, number text not null unique);
create table agent (id int primary key, default_extension_id uuid);
create unique index agent_default_ext on agent (default_extension_id) where default_extension_id is not null;
create table flags (id int primary key, on_call boolean);
create unique index flags_on_call on flags (on_call);
-- A list of states: the server prints it `status = ANY (ARRAY['held'::text, 'paid'::text])`.
create table rooms (id int primary key);
create table bookings (id int primary key, room int not null, guest int not null, status text not null);
create unique index bookings_active on bookings (room, guest) where status in ('held', 'paid');
create table jobs (id int primary key, queue text not null, state varchar(20) not null);
create unique index jobs_active on jobs (queue) where state in ('ready', 'running');
create type ticket_state as enum ('open', 'held', 'closed');
create table tickets (id int primary key, owner int not null, state ticket_state not null);
create unique index tickets_active on tickets (owner) where state in ('open', 'held');
create table slots (id int primary key, room int not null, level int not null);
create unique index slots_low on slots (room) where level in (1, 2);
-- A collation that takes 'a-b' and 'ab' for one.
create collation loose (provider = icu, locale = 'und-u-ka-shifted-ks-level1', deterministic = false);
create table marks (id int primary key, owner int not null, mark text collate loose not null);
create unique index marks_other on marks (owner) where mark <> 'a-b';
create table handles (id int primary key, owner int not null, handle text);
create unique index handles_owner on handles (owner) where handle is not null;
create table posts (id int primary key, slug text not null, state text not null);
create unique index posts_slug on posts (slug) where state <> 'gone';
-- A row with a NULL field is neither IS NULL nor IS NOT NULL.
create type span as (low int, high int);
create table bands (id int primary key, owner int not null, span span);
create unique index bands_owner on bands (owner) where span is not null;
