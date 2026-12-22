Feature: Request Query Predicate Functionality

  Background:
    Given hitbox with policy
      ```yaml
      Enabled:
        ttl: 10s
      ```

  @request @query
  Scenario: Single query parameter match
    Given request predicates
      ```yaml
      - Query:
          cache: { eq: "true" }
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books/victim-prime
			[Query]
			cache: true
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books/victim-prime
			[Query]
			cache: true
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "HIT"

  @request @query
  Scenario: Multiple query parameters match
    Given request predicates
      ```yaml
      - Query:
          page: "1"
          per_page: "10"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 1
      per_page: 10
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 1
      per_page: 10
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "HIT"

  @request @query
  Scenario: Query parameter value mismatch not cached
    Given request predicates
      ```yaml
      - Query:
          page: "1"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 2
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 0 records

  @request @query
  Scenario: Empty query parameter value
    Given request predicates
      ```yaml
      - Query:
          empty: ""
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      empty:
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records

  @request @query
  Scenario: Value in list cached
    Given request predicates
      ```yaml
      - Query:
          page: !in
            - "1"
            - "2"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 1
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 2
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "HIT"

  @request @query
  Scenario: Value not in list not cached
    Given request predicates
      ```yaml
      - Query:
          page:
            - "1"
            - "2"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 3
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 0 records

  @request @query
  Scenario: Empty list behavior
    Given request predicates
      ```yaml
      - Query:
          page: []
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 1
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 0 records

  @request @query
  Scenario: Query parameter exists cached
    Given request predicates
      ```yaml
      - Query:
          page: { exists: }
      ```
    And key extractors
      ```yaml
      - Method:
      - Path: "/v1/authors/{author_id}/books"
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 1
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      [Query]
      page: 2
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "HIT"

  @request @query
  Scenario: Query parameter missing not cached
    Given request predicates
      ```yaml
      - Query:
          page: { exists: }
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 0 records

  @request @query
  Scenario: Value of a repeated query parameter matches
    Given request predicates
      ```yaml
      - Query:
          tag: { eq: "http" }
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books/victim-prime?tag=rust&tag=http
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records

  # "Do not cache previews": a byte that is not UTF-8 in another parameter must
  # not hide `preview=true`, or `Not` would make the preview cacheable
  @request @query
  Scenario: A negated query predicate sees its parameter next to a byte that is not UTF-8
    Given request predicates
      ```yaml
      Not:
        Query:
          preview: { eq: "true" }
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books/victim-prime?preview=true&x=%FF
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 0 records
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books/victim-prime?x=%FF
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records

  @request @query
  Scenario: Query parameter that must be absent is present - not cached
    Given request predicates
      ```yaml
      - Query:
          nocache: { exists: false }
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books?nocache=1
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 0 records

  @request @query
  Scenario: Query parameter that must be absent is missing - cached
    Given request predicates
      ```yaml
      - Query:
          nocache: { exists: false }
      ```
    When execute request
      ```hurl
      GET http://localhost/v1/authors/robert-sheckley/books
      ```
    Then response status is 200
    And response header "X-Cache-Status" is "MISS"
    And cache has 1 records
