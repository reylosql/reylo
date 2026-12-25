select t.owner from tokens t join grants g on t.hash = g.org where g.role = :role
