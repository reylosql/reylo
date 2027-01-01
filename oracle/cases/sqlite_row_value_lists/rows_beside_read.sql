insert into orders :rows::rows(id integer not null, status text not null) on conflict (id) do update set note = (select max(r.status) from :rows::rows(id integer not null, status text not null) as r)
