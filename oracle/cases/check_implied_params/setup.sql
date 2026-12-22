-- A parameter written whole to a column a CHECK holds to a value in the row the write proposes.
create table tokens (
  id int primary key,
  kind text not null,
  name text,
  secret text,
  constraint tokens_name check (kind <> 'service' or name is not null)
);
insert into tokens values (1, 'service', 'svc', 's'), (2, 'user', null, null);

-- A generated column an UPDATE computes again: the WHERE's test of it says nothing of the new row.
create table gen (
  id int primary key,
  kind text not null,
  flag text generated always as (case when kind = 'service' then 'svc' else 'other' end) stored,
  name text,
  constraint gen_name check (flag <> 'svc' or name is not null)
);
insert into gen (id, kind, name) values (1, 'service', 'n'), (2, 'service', 'm');
-- The server takes the NULL the analysis types the parameter against.
update gen set kind = 'user', name = null where flag = 'svc' and id = 2;

-- A row trigger before the write, as the NOT NULL rule meets it too.
create table jobs (id int primary key, kind text not null, owner text, constraint jobs_owner check (kind <> 'owned' or owner is not null));
create function jobs_unown() returns trigger language plpgsql as $$ begin if new.owner is null then new.kind := 'free'; end if; return new; end $$;
create trigger jobs_unown before insert or update on jobs for each row execute function jobs_unown();
insert into jobs values (1, 'owned', null);
create table nn (id int primary key, owner text not null);
create function nn_fill() returns trigger language plpgsql as $$ begin new.owner := coalesce(new.owner, 'x'); return new; end $$;
create trigger nn_fill before insert or update on nn for each row execute function nn_fill();
insert into nn values (1, null);

-- A rule that takes the write elsewhere.
create table ruled (id int primary key, kind text not null, name text, constraint ruled_name check (kind <> 'service' or name is not null));
create table ruled_log (id int, kind text, name text);
create rule ruled_redirect as on insert to ruled do instead insert into ruled_log values (new.id, new.kind, new.name);
insert into ruled values (1, 'service', null);
