-- A virtual generated column's expression changed after the rows were checked, by an ALTER the
-- server may run in place. Each is tried in a procedure that swallows the server's refusal.
create table ga (id int primary key, n int not null, kind varchar(10) as (if(n = 1, 'service', 'other')) virtual, name varchar(10), check (kind <> 'service' or name is not null));
insert into ga (id, n, name) values (1, 2, null);
create procedure try_alter() begin
  declare continue handler for sqlexception begin end;
  alter table ga modify kind varchar(10) as ('service') virtual, algorithm = instant;
  alter table ga modify kind varchar(10) as ('service') virtual, algorithm = inplace;
  alter table ga modify kind varchar(10) as ('service') virtual;
end;
call try_alter();
drop procedure try_alter;
