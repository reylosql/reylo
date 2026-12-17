-- Attack on the rule that a test of `q.f` reduces an outer join only where `f` is a column of q's
-- row, or no function goes by `f`. `display_name(people)` is a computed field that shares its name
-- with a column and answers for a NULL row; `nn(payments)` answers 1 for any row.
create table customers (id int primary key, tier int, label text);
create table orders (id int primary key, customer_id int, total int);
create table people (id int primary key, customer_id int, display_name text);
create table payments (id int primary key, customer_id int, format text);
insert into customers values (1, 1, 'anonymous'), (2, null, 'x'), (3, 3, null);
insert into orders values (1, 1, 10), (2, 1, null), (3, 2, 5), (4, 3, 7);
insert into people values (1, 1, 'Ann'), (2, 2, null);
insert into payments values (1, 1, null), (2, 2, 'card');
create view people_v as select id, customer_id, display_name from people;
create function display_name(people) returns text language sql immutable called on null input as $$ select coalesce($1.display_name, 'anonymous') $$;
create function display_name(people_v) returns text language sql immutable called on null input as $$ select coalesce($1.display_name, 'anonymous') $$;
create function nn(payments) returns int language plpgsql immutable called on null input as $$ begin return 1; end $$;
create function total(payments) returns int language plpgsql immutable called on null input as $$ begin return 1; end $$;
create function fd(payments, int default 1) returns int language plpgsql immutable called on null input as $$ begin return $2; end $$;
create function vf(variadic payments[]) returns int language sql immutable strict as $$ select 1 $$;
create function payments_of(int) returns setof payments language sql stable as $$ select * from payments where customer_id = $1 $$;
create function pay_rows(int) returns table (pid int, fmt text) language sql stable as $$ select id, format from payments where customer_id = $1 $$;
create function people_of(int) returns setof people language sql stable as $$ select * from people where customer_id = $1 $$;
create schema other;
create table other.payments (id int primary key, customer_id int, kind text);
insert into other.payments values (1, 1, 'a');
create function nn(other.payments) returns int language plpgsql immutable called on null input as $$ begin return 1; end $$;
create table "Mixed" (id int primary key, customer_id int, "Name" text);
insert into "Mixed" values (1, 1, 'm');
create function "Name"("Mixed") returns text language sql immutable called on null input as $$ select 'n' $$;
create table measurements (id int, customer_id int, v int, primary key (id, customer_id)) partition by range (customer_id);
create table measurements_a partition of measurements for values from (0) to (100);
insert into measurements values (1, 1, 1);
create function nn(measurements) returns int language plpgsql immutable called on null input as $$ begin return 1; end $$;
create table docs (id int primary key, customer_id int, body jsonb);
insert into docs values (1, 1, '{"a": [1, 2]}');
