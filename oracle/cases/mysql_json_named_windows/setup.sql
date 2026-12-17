-- A window function over a window the WINDOW clause names, inside JSON a statement builds: its type is
-- the one it has under the same window written inline, and so is that of every value beside it, in the
-- same object or in another column. The decimal and the 64-bit integer are read by their types.
create table sales (id int primary key, region varchar(20) not null, rep varchar(20), price decimal(30,12) not null, qty bigint, sold_on date not null);
create table regions (region varchar(20) primary key, manager varchar(20));
