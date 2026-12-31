insert into orders (id, details) values (:id, :details) on conflict (id) do update set details = :details, alt = :details
