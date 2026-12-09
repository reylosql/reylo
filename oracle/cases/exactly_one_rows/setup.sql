-- A scalar subquery that returns exactly one row is that row's value, and a subquery joined LEFT on true that returns exactly one row is never padded with NULLs.
create table roles (id serial primary key, role text not null);
create table people (id int primary key, name text not null);
create table memberships (id int primary key, person_id int not null);
create table dropped (v text not null);
create function drop_row() returns trigger language plpgsql as $$ begin return null; end $$;
create trigger dropped_before before insert on dropped for each row execute function drop_row();
