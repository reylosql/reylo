update texted set quoted = :quoted::nullable(text), kept = :kept::nullable(text) where id = :id
