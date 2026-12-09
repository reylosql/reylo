-- A boolean conjunct equates its column with true, and an inner join's ON meets a partial index's predicate as the WHERE does.
create table did (id int primary key, is_default_outbound boolean not null default false, is_enabled boolean not null default true);
create unique index did_default on did (is_default_outbound) where is_default_outbound;
create table ext (id uuid primary key, number text not null unique);
create table agent (id int primary key, default_extension_id uuid);
create unique index agent_default_ext on agent (default_extension_id) where default_extension_id is not null;
create table flags (id int primary key, on_call boolean);
create unique index flags_on_call on flags (on_call);
