DROP TABLE IF EXISTS @cdm_database_schema.ex2_concept;

CREATE TABLE @cdm_database_schema.ex2_concept (
  concept_id INT,
  concept_name VARCHAR(255),
  vocabulary_id VARCHAR(20),
  standard_concept VARCHAR(1)
);

INSERT INTO @cdm_database_schema.ex2_concept (concept_id, concept_name, vocabulary_id, standard_concept)
VALUES (1, 'Aspirin', 'RxNorm', 'S'),
       (2, 'Ibuprofen', 'RxNorm', NULL),
       (3, 'Type 2 diabetes', 'SNOMED', 'S'),
       (4, 'Asthma', 'SNOMED', NULL),
       (5, 'Cough', 'SNOMED', 'S');

SELECT TOP 4 concept_id,
       vocabulary_id + ': ' + concept_name AS label,
       'C' + CAST(concept_id AS VARCHAR(10)) AS code,
       ISNULL(standard_concept, 'N') AS std,
       IIF(standard_concept = 'S', 1, 0) AS is_std
FROM @cdm_database_schema.ex2_concept
WHERE vocabulary_id <> 'ATC'
ORDER BY vocabulary_id, concept_id;
