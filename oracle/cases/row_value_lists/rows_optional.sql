insert into orders :rows::rows(id int not null, status? text not null) on conflict (id) do update set status = excluded.status
