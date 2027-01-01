insert into orders :rows::rows(id? int not null, details jsonb not null) on conflict (id) do update set details = excluded.details
