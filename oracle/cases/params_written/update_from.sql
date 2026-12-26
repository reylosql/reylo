update users set email = :email, name = :name from contacts c where c.id = users.id and c.name = :contact
