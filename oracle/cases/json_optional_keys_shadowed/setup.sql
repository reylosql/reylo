-- json_strip_nulls and jsonb_strip_nulls are read as the built-ins only where their name can be nothing else: a call qualified with a schema is that schema's function, and an unqualified one may resolve to a function a user defined under the name, here over json, which the built-in jsonb_strip_nulls does not take. Each writes the null members back.
create table member (id bigint primary key, bio text);
create function public.jsonb_strip_nulls(j json) returns jsonb language sql immutable as $$ select jsonb_build_object('bio', null, 'id', null) $$;
create schema app;
create function app.json_strip_nulls(j json) returns json language sql immutable as $$ select json_build_object('bio', null) $$;
insert into member values (1, null), (2, 'hi');
