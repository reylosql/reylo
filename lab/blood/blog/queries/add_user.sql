insert into users (email, name, bio)
values (:email, :name, :bio)
returning id, created_at
