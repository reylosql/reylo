insert into accounts (id, status) values (:id, :status) on conflict (id) do nothing returning status, m, s
