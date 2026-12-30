create domain amount as numeric(10,2);
create domain price as amount;
create domain short_name as varchar(4);
create table items (cost price not null, name short_name);
