-- file 1 of 2
-- loses data: typed.id
alter table typed drop column id;
alter table typed add column a integer constraint a_typed not null;
alter table typed of ty;
create table w (
  a integer constraint a_required not null
);
create table x (
  b integer constraint x_b_named not null no inherit,
  c integer generated always as identity constraint x_c_named not null
);
alter table h alter column a drop not null;
alter table h add constraint h_a_named not null a no inherit not valid;
alter table k add constraint k_a_named not null a no inherit not valid;
alter table u add column b integer default 0 constraint b_required not null;
alter table v add constraint a_not_null check (a is distinct from null) not valid;
alter table v rename constraint v_a_old to v_a_new;
alter table y add constraint y_id_named not null id;
alter table y alter column id add generated always as identity;
do $reylo$ declare s regclass := pg_get_serial_sequence('public.y', 'id'); goal numeric := 1; reach numeric; c record; begin for c in select d.refobjid::regclass as rel, a.attname, a.atttypid in ('int2'::regtype, 'int4'::regtype, 'int8'::regtype) as plain from pg_depend d join pg_attribute a on a.attrelid = d.refobjid and a.attnum = d.refobjsubid where d.classid = 'pg_class'::regclass and d.objid = s and d.refclassid = 'pg_class'::regclass and d.deptype in ('a', 'i') union all select ad.adrelid::regclass, a.attname, a.atttypid in ('int2'::regtype, 'int4'::regtype, 'int8'::regtype) and r.relkind in ('r', 'p') and pg_get_expr(ad.adbin, ad.adrelid) = format('nextval(%L::regclass)', s::text) from pg_depend d join pg_attrdef ad on ad.oid = d.objid join pg_attribute a on a.attrelid = ad.adrelid and a.attnum = ad.adnum join pg_class r on r.oid = ad.adrelid where d.classid = 'pg_attrdef'::regclass and d.refclassid = 'pg_class'::regclass and d.refobjid = s union all select null, null, false from pg_depend d where d.classid = 'pg_type'::regclass and d.refclassid = 'pg_class'::regclass and d.refobjid = s loop if not c.plain then return; end if; begin execute format('lock table %s in share mode', c.rel); exception when insufficient_privilege then return; end; execute format('select max(%I)::numeric + 1 from %s', c.attname, c.rel) into reach; if reach > goal and reach between 1 and (select seqmax from pg_sequence where seqrelid = s) then goal := reach; end if; end loop; perform set_config('reylo.sequence_goal', goal::text, true); end $reylo$;
do $reylo$ declare s regclass := pg_get_serial_sequence('public.y', 'id'); goal numeric := nullif(current_setting('reylo.sequence_goal', true), '')::numeric; stands numeric; begin perform set_config('reylo.sequence_goal', '', true); if goal is null then return; end if; execute format('select case when is_called then last_value::numeric + (1) else last_value end from %s', s) into stands; if goal > stands then execute format('alter sequence %s restart with %s', s, goal); end if; end $reylo$;
alter table z add constraint z_a_named not null a no inherit not valid;
-- file 2 of 2
alter table h validate constraint h_a_named;
alter table k validate constraint k_a_named;
alter table v validate constraint a_not_null;
alter table z validate constraint z_a_named;
alter table v alter column a set not null;
alter table v drop constraint a_not_null;
