with kept as (insert into orders :rows::rows(status text not null) returning id) insert into log (status) select r.status from :rows::rows(status text not null) as r
