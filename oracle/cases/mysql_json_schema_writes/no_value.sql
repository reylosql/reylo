update orders o join lists l on l.id = o.id set o.details = :doc, l.tags = :doc where o.id = :id
