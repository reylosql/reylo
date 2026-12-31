insert into tasks :row::row(id int not null, title? text not null, priority int) returning id, title, priority
