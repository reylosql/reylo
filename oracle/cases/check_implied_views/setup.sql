-- A view's column takes its name from the view, not the table: a CHECK holds the table's column,
-- whatever the view calls it.
create table tokens2 (id int primary key, kind text not null, name text, other text, constraint tokens2_name check (kind <> 'service' or name is not null));
insert into tokens2 values (1, 'service', 'n', null), (2, 'user', null, 'o');
create view sv as select * from tokens2 where kind = 'service';
create view sw (name, x) as select other, name from tokens2 where kind = 'service';
create view sb with (security_barrier) as select * from tokens2 where kind = 'service';
create view so as select * from tokens2 where kind = 'service' with check option;
