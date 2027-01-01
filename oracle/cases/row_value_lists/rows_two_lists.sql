with kept as (insert into orders :rows::rows(status text not null) returning id) insert into archive :rows::rows(status text not null)
