-- A row written through a view, under an INSTEAD rule, or by an INSTEAD OF trigger need not pass the
-- view's WHERE or keep the table's NOT NULL, so JSON a RETURNING list builds of it, of its whole row
-- or of a column, reads it as the write returns it. A value of another relation keeps its types.
create table amounts (id int primary key, tag text not null, qty bigint);
create view kept as select id, tag, qty from amounts where qty is not null;
create table ruled (id int primary key, v int not null);
create table ruled_log (id int, v int);
create rule ruled_ins as on insert to ruled do instead insert into ruled_log values (new.id, null) returning ruled_log.id, ruled_log.v;
create table base_t (id int primary key, v int not null, amount numeric(30,12) not null check (amount >= 0));
insert into base_t values (1, 2, 1234567890123456.123456789012);
create view tv as select id, v from base_t;
create function tv_ins() returns trigger language plpgsql as $$ begin new.v := null; return new; end $$;
create trigger tv_i instead of insert on tv for each row execute function tv_ins();
