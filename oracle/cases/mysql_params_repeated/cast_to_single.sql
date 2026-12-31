select id from gauges where (:least::nullable(real) is null or level >= :least::nullable(real)) and (level < :most::float(24) or single = :most)
