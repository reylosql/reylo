create table x (id integer primary key, v integer check (v >= 0));
create view v as select id from e;
create trigger t instead of insert on v begin insert into x (v) values (new.id); end;
create view d as select id, v from x;
create view e as select id from d;
