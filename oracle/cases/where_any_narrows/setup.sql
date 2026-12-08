-- = ANY and IN (subquery) narrow the tested value as IN (list) does; ALL and NOT IN hold of NULL over no element.
create table t (a text, b text);
-- A user's operator may be true of NULL.
create function eqn2(text, text) returns bool language sql immutable as $$ select $1 is null $$;
create operator === (leftarg = text, rightarg = text, function = eqn2);
insert into t values (null, null), ('q', 'q');
create table w (id int primary key);
insert into w values (1);
