insert into users (email, name, bio, role) values (:email, :name, :bio, :role) returning id, created_at
