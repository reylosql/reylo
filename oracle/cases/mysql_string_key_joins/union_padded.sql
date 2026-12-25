select h.id from hits h join (select padded from hits union select padded from hits) g on g.padded = h.padded where h.id = :id
