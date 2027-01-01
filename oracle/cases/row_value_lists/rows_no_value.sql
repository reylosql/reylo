with kept as (insert into orders :rows::rows(status text not null) returning id) insert into closed :rows::rows(status text not null)
