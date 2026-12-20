-- Functions whose names a refused write's context spells with quotes or a dot: a write inside a
-- function labelled stable is the label's, and one inside a volatile function is the statement's.
-- None of the schemas is on the search_path, so PL/pgSQL's frames qualify the names.
create sequence turns;
create schema "position";
create function "position".bump(int) returns int language plpgsql volatile as $$ begin return nextval('turns')::int; end $$;
create schema app;
create function app."getId"(id int) returns int language plpgsql stable as $$ begin perform nextval('turns'); return id; end $$;
create function public."app.turn"() returns int language sql stable as $$ select nextval('turns')::int $$;
