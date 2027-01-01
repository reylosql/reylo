update orders o join plain p on p.id = o.id set o.details = :details, p.details = :other where o.id = :id
