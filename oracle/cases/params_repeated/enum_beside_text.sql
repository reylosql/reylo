select a.id from audit a join users u on u.id = a.id where u.name = :x and a.action = :x::audit_action
