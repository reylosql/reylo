select id from amounts where :min is null or whole >= :min or part >= :min
