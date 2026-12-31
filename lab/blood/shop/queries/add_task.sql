insert into tasks :row::row(id integer not null, title? text not null, priority integer) returning id, title, priority
