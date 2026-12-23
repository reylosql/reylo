-- A CHECK made NOT ENFORCED, a row written that breaks it, then ENFORCED again: the server checks
-- the rows there and refuses (3819), so the CHECK stays NOT ENFORCED and holds nothing.
create table ae (id int primary key, kind varchar(10) not null, name varchar(10), constraint ae_name check (kind <> 'x' or name is not null));
alter table ae alter check ae_name not enforced;
insert into ae values (1, 'x', null);
create procedure try_enforce() begin declare continue handler for sqlexception begin end; alter table ae alter check ae_name enforced; end;
call try_enforce();
drop procedure try_enforce;
