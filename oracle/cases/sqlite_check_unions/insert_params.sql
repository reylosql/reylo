insert into orders (id, status, tier, plan, note) values (:id, :status, :tier, :plan, :note) on conflict (id) do update set status = :new_status returning status, tier
