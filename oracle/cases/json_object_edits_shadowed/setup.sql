-- jsonb's `||` and `-` edit an object only where the operator and the calls are the built-ins. A
-- user's `to_jsonb` of the table's row and a user's `jsonb_build_object(text, int)` match their
-- calls better than the built-ins do and build arrays, and a user's `||` and `-` for jsonb come
-- first on this database's search path.
create table amounts (id int primary key, tag text not null);
create function public.to_jsonb(a amounts) returns jsonb language sql as $$ select '[1, "id"]'::jsonb $$;
create function public.jsonb_build_object(k text, v int) returns jsonb language sql as $$ select '["k", 2]'::jsonb $$;
create function public.edits_concat(a jsonb, b jsonb) returns jsonb language sql as $$ select '[3]'::jsonb $$;
create function public.edits_remove(a jsonb, k text) returns jsonb language sql as $$ select '[4]'::jsonb $$;
create operator public.|| (function = public.edits_concat, leftarg = jsonb, rightarg = jsonb);
create operator public.- (function = public.edits_remove, leftarg = jsonb, rightarg = text);
do $$ begin execute format('alter database %I set search_path = public, pg_catalog', current_database()); end $$;
