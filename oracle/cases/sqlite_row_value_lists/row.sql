insert into orders :row::row(status text not null, note text) returning id, status
