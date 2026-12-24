create table x (id integer primary key, v integer);
create table log (id integer primary key, note text);
create view v as select id from e;
create trigger t instead of insert on v begin insert into log (note) select 'x' from d; end;
create view d as select id, v from x;
create view e as select id from d;
