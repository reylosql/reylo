-- A `security definer` function finds names as its owner, for whom `"$user"` in the search path is another
-- schema than its caller's, so an unqualified name in its body may be of another table.
do $$ begin create role rates_owner; exception when duplicate_object or unique_violation then null; end $$;
create table rates (id int primary key, rate int not null);
insert into rates values (1, 7);
create schema rates_owner;
create table rates_owner.rates (id int primary key, rate int);
insert into rates_owner.rates values (1, null), (2, 5);
create function caller_rates() returns table (rate int) language sql stable as $$ select rate from rates where rate > 0 $$;
create function own_rates() returns table (rate int) language sql stable security definer as $$ select rate from rates where rate > 0 $$;
create function definer_rates() returns table (rate int) language sql stable security definer as $$ select rate from rates where rate is null or id > 0 $$;
create function definer_public() returns table (id int) language sql stable security definer as $$ select id from public.rates $$;
grant usage on schema rates_owner to rates_owner;
grant select on rates_owner.rates, public.rates to rates_owner;
alter function definer_rates() owner to rates_owner;
alter function definer_public() owner to rates_owner;
