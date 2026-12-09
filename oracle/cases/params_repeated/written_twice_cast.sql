insert into users (id, name, email) values (:id, :name, :name::text) returning email
