insert into items :items::rows(name varchar(4), cost numeric(10,2) not null)
returning cost, name
