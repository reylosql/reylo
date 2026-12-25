select t.id from tokens t join tokens u on t.hash = hashbytes('SHA2_256', u.code) where u.id = :id
