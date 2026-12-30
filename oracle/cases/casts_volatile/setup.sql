-- A conversion the server writes on its own may run a volatile function of a user's, which answers a
-- WHERE and the select list apart: an expression that converts is no one value for its row.
create type priority as enum ('p1', 'p2');
create type urgency as enum ('now', 'later');
create function urgency_of(priority) returns urgency language sql volatile as $$ select case when random() < 0.5 then 'now'::urgency end $$;
create function pressing(priority) returns boolean language sql volatile as $$ select random() < 0.5 $$;
create cast (priority as urgency) with function urgency_of(priority) as implicit;
create cast (priority as boolean) with function pressing(priority) as implicit;
create table tickets (id int primary key, urgency urgency, priority priority not null, title text);
insert into tickets select i, null, 'p1', 't' from generate_series(1, 40) i;
