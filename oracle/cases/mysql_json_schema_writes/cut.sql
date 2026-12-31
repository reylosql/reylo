insert into orders (details) values (cast(cast(:details as json) as char(17)))
