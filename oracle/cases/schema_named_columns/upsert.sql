insert into app.orgs (id, name, plan) values (:id, :name, 'free') on conflict (id) do update set name = app.orgs.name || excluded.name returning app.orgs.name
