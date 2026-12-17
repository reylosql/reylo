-- jsonb's `||` of two objects lays the right one's keys over the left's, and its `-` of a key takes
-- that key off. What each operand builds is edited, and a decimal or a 64-bit integer past 2^53
-- keeps its type inside the edited object, as inside one a constructor builds. A dropped column
-- is in no whole row, and a function's whole row is its one value where it returns no row type.
create table amounts (id int primary key, bucket varchar(20) not null, tag varchar(30) not null, cost numeric(30,12) not null, qty bigint, note varchar(30), ok boolean, doc jsonb, gone int);
alter table amounts drop column gone;
create table extras (id int primary key, amount_id int references amounts (id), label text not null, weight numeric);
create function whole_amounts() returns setof amounts language sql stable as $$ select * from amounts $$;
