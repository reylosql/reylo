with kept as (insert into orders :rows::rows(status text not null, kind text) returning id) insert into log :rows::rows(status text not null, kind text)
