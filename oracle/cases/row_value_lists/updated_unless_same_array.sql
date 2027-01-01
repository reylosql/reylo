update orders set tags = :tags where tags is distinct from :tags and id = :id
