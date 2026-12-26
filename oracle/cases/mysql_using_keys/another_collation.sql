select c.code, c.n from tags t join codes c using (code) where t.id = :id
