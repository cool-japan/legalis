//! Image-to-RDF extraction for legal documents.
//!
//! This module converts what was recognised in an image (text, tables,
//! signatures) to RDF. The recognition itself is done by an
//! [`ElementExtractor`]: a [`tesseract::TesseractExtractor`] for text, which
//! needs the program Tesseract, or one of yours, such as an OCR service.

pub mod tesseract;

use crate::iri::{encode_segment, legalis_iri};
use crate::{LodError, LodResult, RdfValue, Triple};
use std::collections::HashMap;

/// Represents an image with metadata.
#[derive(Debug, Clone)]
pub struct ImageDocument {
    /// Image identifier
    pub id: String,
    /// Image path or URL
    pub source: String,
    /// Image width in pixels
    pub width: Option<u32>,
    /// Image height in pixels
    pub height: Option<u32>,
    /// Image format (PNG, JPEG, etc.)
    pub format: Option<String>,
    /// Creation date
    pub created: Option<String>,
}

/// Extracted visual element from an image.
#[derive(Debug, Clone, PartialEq)]
pub struct VisualElement {
    /// Element type (text, diagram, table, signature, etc.)
    pub element_type: ElementType,
    /// Bounding box (x, y, width, height)
    pub bbox: BoundingBox,
    /// Extracted content/text
    pub content: Option<String>,
    /// Confidence score (0.0 to 1.0)
    pub confidence: f64,
    /// Additional properties
    pub properties: HashMap<String, String>,
}

/// Type of visual element.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ElementType {
    /// Text block
    Text,
    /// Heading or title
    Heading,
    /// Table
    Table,
    /// Diagram or chart
    Diagram,
    /// Signature
    Signature,
    /// Seal or stamp
    Seal,
    /// Logo
    Logo,
    /// Image or photo
    Image,
    /// Form field
    FormField,
    /// Custom type
    Custom(String),
}

impl ElementType {
    /// Converts to RDF class URI.
    pub fn to_rdf_class(&self) -> String {
        match self {
            ElementType::Text => "legalis:TextElement".to_string(),
            ElementType::Heading => "legalis:HeadingElement".to_string(),
            ElementType::Table => "legalis:TableElement".to_string(),
            ElementType::Diagram => "legalis:DiagramElement".to_string(),
            ElementType::Signature => "legalis:SignatureElement".to_string(),
            ElementType::Seal => "legalis:SealElement".to_string(),
            ElementType::Logo => "legalis:LogoElement".to_string(),
            ElementType::Image => "legalis:ImageElement".to_string(),
            ElementType::FormField => "legalis:FormFieldElement".to_string(),
            ElementType::Custom(s) => legalis_iri(&s.replace(' ', "")),
        }
    }
}

/// Bounding box for visual elements.
#[derive(Debug, Clone, PartialEq)]
pub struct BoundingBox {
    /// X coordinate (top-left)
    pub x: f64,
    /// Y coordinate (top-left)
    pub y: f64,
    /// Width
    pub width: f64,
    /// Height
    pub height: f64,
}

impl BoundingBox {
    /// Creates a new bounding box.
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Calculates the area of the bounding box.
    pub fn area(&self) -> f64 {
        self.width * self.height
    }

    /// Checks if this box overlaps with another.
    pub fn overlaps(&self, other: &BoundingBox) -> bool {
        !(self.x + self.width < other.x
            || other.x + other.width < self.x
            || self.y + self.height < other.y
            || other.y + other.height < self.y)
    }

    /// Calculates intersection-over-union (IoU) with another box.
    pub fn iou(&self, other: &BoundingBox) -> f64 {
        if !self.overlaps(other) {
            return 0.0;
        }

        let x_left = self.x.max(other.x);
        let y_top = self.y.max(other.y);
        let x_right = (self.x + self.width).min(other.x + other.width);
        let y_bottom = (self.y + self.height).min(other.y + other.height);

        let intersection = (x_right - x_left) * (y_bottom - y_top);
        let union = self.area() + other.area() - intersection;

        if union > 0.0 {
            intersection / union
        } else {
            0.0
        }
    }
}

/// Recognises the elements of an image.
pub trait ElementExtractor: Send + Sync {
    /// The elements of the image, each with the confidence of the
    /// recognition.
    ///
    /// # Errors
    ///
    /// When the image cannot be read or its elements cannot be recognised; an
    /// error of [`LodError::is_not_configured`] when the backend is missing.
    fn extract(&self, image: &ImageDocument) -> LodResult<Vec<VisualElement>>;
}

/// Image-to-RDF converter.
pub struct ImageToRdfConverter {
    /// Base URI for generated resources
    base_uri: String,
    /// Minimum confidence threshold
    confidence_threshold: f64,
}

impl ImageToRdfConverter {
    /// Creates a new image-to-RDF converter.
    pub fn new(base_uri: impl Into<String>) -> Self {
        Self {
            base_uri: base_uri.into(),
            confidence_threshold: 0.5,
        }
    }

    /// Sets the confidence threshold.
    pub fn with_threshold(mut self, threshold: f64) -> Self {
        self.confidence_threshold = threshold;
        self
    }

    /// Converts an image document with extracted elements to RDF triples.
    pub fn convert(&self, image: &ImageDocument, elements: &[VisualElement]) -> Vec<Triple> {
        let mut triples = Vec::new();

        // Image document metadata
        let image_uri = format!("{}image/{}", self.base_uri, encode_segment(&image.id));

        triples.push(Triple {
            subject: image_uri.clone(),
            predicate: "rdf:type".to_string(),
            object: RdfValue::Uri("legalis:ImageDocument".to_string()),
        });

        triples.push(Triple {
            subject: image_uri.clone(),
            predicate: "dcterms:identifier".to_string(),
            object: RdfValue::string(&image.id),
        });

        triples.push(Triple {
            subject: image_uri.clone(),
            predicate: "legalis:source".to_string(),
            object: RdfValue::string(&image.source),
        });

        if let Some(width) = image.width {
            triples.push(Triple {
                subject: image_uri.clone(),
                predicate: "legalis:width".to_string(),
                object: RdfValue::integer(width as i64),
            });
        }

        if let Some(height) = image.height {
            triples.push(Triple {
                subject: image_uri.clone(),
                predicate: "legalis:height".to_string(),
                object: RdfValue::integer(height as i64),
            });
        }

        if let Some(ref format) = image.format {
            triples.push(Triple {
                subject: image_uri.clone(),
                predicate: "dcterms:format".to_string(),
                object: RdfValue::string(format),
            });
        }

        if let Some(ref created) = image.created {
            triples.push(Triple {
                subject: image_uri.clone(),
                predicate: "dcterms:created".to_string(),
                object: RdfValue::string(created),
            });
        }

        // Visual elements
        for (idx, element) in elements.iter().enumerate() {
            if element.confidence < self.confidence_threshold {
                continue;
            }

            let image_id = encode_segment(&image.id);
            let element_uri = format!("{}element/{image_id}/{idx}", self.base_uri);

            // Element type
            triples.push(Triple {
                subject: element_uri.clone(),
                predicate: "rdf:type".to_string(),
                object: RdfValue::Uri(element.element_type.to_rdf_class()),
            });

            // Link to parent image
            triples.push(Triple {
                subject: element_uri.clone(),
                predicate: "legalis:partOfImage".to_string(),
                object: RdfValue::Uri(image_uri.clone()),
            });

            // Bounding box
            triples.push(Triple {
                subject: element_uri.clone(),
                predicate: "legalis:boundingBoxX".to_string(),
                object: RdfValue::TypedLiteral(
                    element.bbox.x.to_string(),
                    "xsd:double".to_string(),
                ),
            });

            triples.push(Triple {
                subject: element_uri.clone(),
                predicate: "legalis:boundingBoxY".to_string(),
                object: RdfValue::TypedLiteral(
                    element.bbox.y.to_string(),
                    "xsd:double".to_string(),
                ),
            });

            triples.push(Triple {
                subject: element_uri.clone(),
                predicate: "legalis:boundingBoxWidth".to_string(),
                object: RdfValue::TypedLiteral(
                    element.bbox.width.to_string(),
                    "xsd:double".to_string(),
                ),
            });

            triples.push(Triple {
                subject: element_uri.clone(),
                predicate: "legalis:boundingBoxHeight".to_string(),
                object: RdfValue::TypedLiteral(
                    element.bbox.height.to_string(),
                    "xsd:double".to_string(),
                ),
            });

            // Content
            if let Some(ref content) = element.content {
                triples.push(Triple {
                    subject: element_uri.clone(),
                    predicate: "legalis:extractedText".to_string(),
                    object: RdfValue::string(content),
                });
            }

            // Confidence
            triples.push(Triple {
                subject: element_uri.clone(),
                predicate: "legalis:confidence".to_string(),
                object: RdfValue::TypedLiteral(
                    element.confidence.to_string(),
                    "xsd:double".to_string(),
                ),
            });

            // Additional properties
            let mut properties: Vec<_> = element.properties.iter().collect();
            properties.sort();
            for (key, value) in properties {
                triples.push(Triple {
                    subject: element_uri.clone(),
                    predicate: legalis_iri(key),
                    object: RdfValue::string(value),
                });
            }
        }

        // Add reverse link from image to elements
        triples.push(Triple {
            subject: image_uri,
            predicate: "legalis:elementCount".to_string(),
            object: RdfValue::integer(
                elements
                    .iter()
                    .filter(|e| e.confidence >= self.confidence_threshold)
                    .count() as i64,
            ),
        });

        triples
    }

    /// Lets a backend recognise the elements of an image and returns those
    /// that reach the confidence threshold.
    ///
    /// # Errors
    ///
    /// The error of the backend, or [`LodError::SerializationError`] when it
    /// returns a confidence outside of 0 to 1 or a box that is none.
    pub fn extract_with(
        &self,
        extractor: &dyn ElementExtractor,
        image: &ImageDocument,
    ) -> LodResult<Vec<VisualElement>> {
        let mut elements = extractor.extract(image)?;
        for element in &elements {
            let b = &element.bbox;
            let box_holds = [b.x, b.y, b.width, b.height].iter().all(|v| v.is_finite())
                && b.width >= 0.0
                && b.height >= 0.0;
            if !box_holds || !(0.0..=1.0).contains(&element.confidence) {
                return Err(LodError::SerializationError(format!(
                    "the extractor returned an impossible element: {element:?}"
                )));
            }
        }
        elements.retain(|element| element.confidence >= self.confidence_threshold);
        Ok(elements)
    }

    /// Always an error: which extractor to use has to be said.
    ///
    /// # Errors
    ///
    /// An error of [`LodError::is_not_configured`].
    pub fn try_extract_elements(&self, image: &ImageDocument) -> LodResult<Vec<VisualElement>> {
        Err(LodError::not_configured(format!(
            "an ElementExtractor for the image {}; use `extract_with`",
            image.id
        )))
    }

    /// Always empty, which does not mean that the image is.
    #[deprecated(
        since = "0.1.7",
        note = "nothing is extracted without a backend; use `extract_with`"
    )]
    pub fn extract_elements(&self, image: &ImageDocument) -> Vec<VisualElement> {
        self.try_extract_elements(image).unwrap_or_default()
    }
}

/// Statistics about image extraction.
#[derive(Debug, Clone)]
pub struct ExtractionStats {
    /// Total number of images processed
    pub total_images: usize,
    /// Total elements extracted
    pub total_elements: usize,
    /// Elements by type
    pub by_type: HashMap<ElementType, usize>,
    /// Average confidence
    pub avg_confidence: f64,
}

impl ExtractionStats {
    /// Creates statistics from extracted elements.
    pub fn from_elements(images_count: usize, elements: &[VisualElement]) -> Self {
        let mut by_type: HashMap<ElementType, usize> = HashMap::new();
        let mut total_confidence = 0.0;

        for element in elements {
            *by_type.entry(element.element_type.clone()).or_insert(0) += 1;
            total_confidence += element.confidence;
        }

        let avg_confidence = if elements.is_empty() {
            0.0
        } else {
            total_confidence / elements.len() as f64
        };

        Self {
            total_images: images_count,
            total_elements: elements.len(),
            by_type,
            avg_confidence,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn create_test_image() -> ImageDocument {
        ImageDocument {
            id: "test-img-001".to_string(),
            source: "/path/to/image.png".to_string(),
            width: Some(800),
            height: Some(600),
            format: Some("PNG".to_string()),
            created: Some("2024-01-01".to_string()),
        }
    }

    fn create_test_element() -> VisualElement {
        VisualElement {
            element_type: ElementType::Text,
            bbox: BoundingBox::new(10.0, 20.0, 100.0, 50.0),
            content: Some("Test content".to_string()),
            confidence: 0.9,
            properties: HashMap::new(),
        }
    }

    #[test]
    fn test_image_document_creation() {
        let img = create_test_image();
        assert_eq!(img.id, "test-img-001");
        assert_eq!(img.width, Some(800));
        assert_eq!(img.height, Some(600));
    }

    #[test]
    fn test_element_type_to_rdf() {
        assert_eq!(ElementType::Text.to_rdf_class(), "legalis:TextElement");
        assert_eq!(ElementType::Table.to_rdf_class(), "legalis:TableElement");
        assert_eq!(
            ElementType::Signature.to_rdf_class(),
            "legalis:SignatureElement"
        );
    }

    #[test]
    fn test_bounding_box_area() {
        let bbox = BoundingBox::new(0.0, 0.0, 100.0, 50.0);
        assert_eq!(bbox.area(), 5000.0);
    }

    #[test]
    fn test_bounding_box_overlap() {
        let bbox1 = BoundingBox::new(0.0, 0.0, 100.0, 100.0);
        let bbox2 = BoundingBox::new(50.0, 50.0, 100.0, 100.0);
        let bbox3 = BoundingBox::new(200.0, 200.0, 100.0, 100.0);

        assert!(bbox1.overlaps(&bbox2));
        assert!(!bbox1.overlaps(&bbox3));
    }

    #[test]
    fn test_bounding_box_iou() {
        let bbox1 = BoundingBox::new(0.0, 0.0, 100.0, 100.0);
        let bbox2 = BoundingBox::new(50.0, 50.0, 100.0, 100.0);

        let iou = bbox1.iou(&bbox2);
        assert!(iou > 0.0 && iou < 1.0);

        let bbox3 = BoundingBox::new(0.0, 0.0, 100.0, 100.0);
        let iou_same = bbox1.iou(&bbox3);
        assert!((iou_same - 1.0).abs() < 0.001);
    }

    #[test]
    fn test_converter_creation() {
        let converter = ImageToRdfConverter::new("http://example.org/");
        assert_eq!(converter.base_uri, "http://example.org/");
        assert_eq!(converter.confidence_threshold, 0.5);
    }

    #[test]
    fn test_converter_with_threshold() {
        let converter = ImageToRdfConverter::new("http://example.org/").with_threshold(0.8);
        assert_eq!(converter.confidence_threshold, 0.8);
    }

    #[test]
    fn test_convert_to_rdf() {
        let converter = ImageToRdfConverter::new("http://example.org/");
        let image = create_test_image();
        let elements = vec![create_test_element()];

        let triples = converter.convert(&image, &elements);

        assert!(!triples.is_empty());
        assert!(triples.iter().any(|t| t.predicate == "rdf:type"
            && matches!(&t.object, RdfValue::Uri(u) if u == "legalis:ImageDocument")));
        assert!(triples.iter().any(|t| t.predicate == "dcterms:identifier"));
        assert!(triples.iter().any(|t| t.predicate == "legalis:width"));
    }

    #[test]
    fn test_element_conversion() {
        let converter = ImageToRdfConverter::new("http://example.org/");
        let image = create_test_image();
        let elements = vec![create_test_element()];

        let triples = converter.convert(&image, &elements);

        assert!(triples.iter().any(|t| t.predicate == "legalis:partOfImage"));
        assert!(
            triples
                .iter()
                .any(|t| t.predicate == "legalis:boundingBoxX")
        );
        assert!(
            triples
                .iter()
                .any(|t| t.predicate == "legalis:extractedText")
        );
        assert!(triples.iter().any(|t| t.predicate == "legalis:confidence"));
    }

    #[test]
    fn test_confidence_filtering() {
        let converter = ImageToRdfConverter::new("http://example.org/").with_threshold(0.95);
        let image = create_test_image();
        let elements = vec![
            VisualElement {
                element_type: ElementType::Text,
                bbox: BoundingBox::new(0.0, 0.0, 10.0, 10.0),
                content: Some("Low confidence".to_string()),
                confidence: 0.5,
                properties: HashMap::new(),
            },
            VisualElement {
                element_type: ElementType::Text,
                bbox: BoundingBox::new(0.0, 0.0, 10.0, 10.0),
                content: Some("High confidence".to_string()),
                confidence: 0.99,
                properties: HashMap::new(),
            },
        ];

        let triples = converter.convert(&image, &elements);

        // Should only include high-confidence element
        let element_count = triples
            .iter()
            .filter(|t| t.predicate == "legalis:extractedText")
            .count();
        assert_eq!(element_count, 1);
    }

    #[test]
    fn test_extraction_stats() {
        let elements = vec![
            VisualElement {
                element_type: ElementType::Text,
                bbox: BoundingBox::new(0.0, 0.0, 10.0, 10.0),
                content: None,
                confidence: 0.8,
                properties: HashMap::new(),
            },
            VisualElement {
                element_type: ElementType::Table,
                bbox: BoundingBox::new(0.0, 0.0, 10.0, 10.0),
                content: None,
                confidence: 0.9,
                properties: HashMap::new(),
            },
        ];

        let stats = ExtractionStats::from_elements(1, &elements);

        assert_eq!(stats.total_images, 1);
        assert_eq!(stats.total_elements, 2);
        assert!((stats.avg_confidence - 0.85).abs() < 0.001);
        assert_eq!(stats.by_type.len(), 2);
    }

    #[test]
    fn test_visual_element_with_properties() {
        let mut element = create_test_element();
        element
            .properties
            .insert("language".to_string(), "en".to_string());
        element
            .properties
            .insert("font".to_string(), "Arial".to_string());

        let converter = ImageToRdfConverter::new("http://example.org/");
        let image = create_test_image();
        let triples = converter.convert(&image, &[element]);

        assert!(triples.iter().any(|t| t.predicate == "legalis:language"));
        assert!(triples.iter().any(|t| t.predicate == "legalis:font"));
    }

    #[test]
    fn test_multiple_elements() {
        let converter = ImageToRdfConverter::new("http://example.org/");
        let image = create_test_image();
        let elements = vec![
            VisualElement {
                element_type: ElementType::Heading,
                bbox: BoundingBox::new(0.0, 0.0, 200.0, 50.0),
                content: Some("Title".to_string()),
                confidence: 0.95,
                properties: HashMap::new(),
            },
            VisualElement {
                element_type: ElementType::Text,
                bbox: BoundingBox::new(0.0, 60.0, 200.0, 100.0),
                content: Some("Body text".to_string()),
                confidence: 0.9,
                properties: HashMap::new(),
            },
        ];

        let triples = converter.convert(&image, &elements);

        // Check element count
        let count_triple = triples
            .iter()
            .find(|t| t.predicate == "legalis:elementCount");
        assert!(count_triple.is_some());
    }

    #[test]
    fn test_custom_element_type() {
        let custom_type = ElementType::Custom("Annotation".to_string());
        assert_eq!(custom_type.to_rdf_class(), "legalis:Annotation");
    }

    #[test]
    fn test_empty_elements() {
        let converter = ImageToRdfConverter::new("http://example.org/");
        let image = create_test_image();
        let triples = converter.convert(&image, &[]);

        // Should still have image metadata
        assert!(
            triples
                .iter()
                .any(|t| matches!(&t.object, RdfValue::Uri(u) if u == "legalis:ImageDocument"))
        );

        // Element count should be 0
        let count_triple = triples
            .iter()
            .find(|t| t.predicate == "legalis:elementCount");
        assert!(count_triple.is_some());
    }

    #[test]
    fn nothing_is_extracted_without_a_backend() {
        let converter = ImageToRdfConverter::new("http://example.org/");
        let error = converter
            .try_extract_elements(&create_test_image())
            .unwrap_err();
        assert!(error.is_not_configured());
    }

    struct Fixed(Result<f64, ()>);

    impl ElementExtractor for Fixed {
        fn extract(&self, image: &ImageDocument) -> LodResult<Vec<VisualElement>> {
            assert_eq!(image.id, "test-img-001");
            let confidence = self
                .0
                .map_err(|()| LodError::not_configured("an OCR service"))?;
            let unsure = VisualElement {
                confidence: 0.1,
                ..create_test_element()
            };
            let sure = VisualElement {
                confidence,
                ..create_test_element()
            };
            Ok(vec![unsure, sure])
        }
    }

    #[test]
    fn a_backend_is_asked_and_checked() {
        let converter = ImageToRdfConverter::new("http://example.org/");
        let image = create_test_image();
        let elements = converter.extract_with(&Fixed(Ok(0.8)), &image).unwrap();
        assert_eq!(elements.len(), 1);
        assert_eq!(elements[0].confidence, 0.8);
        assert!(converter.extract_with(&Fixed(Ok(1.5)), &image).is_err());
        assert!(
            converter
                .extract_with(&Fixed(Ok(f64::NAN)), &image)
                .is_err()
        );
        let error = converter.extract_with(&Fixed(Err(())), &image).unwrap_err();
        assert!(error.is_not_configured());
    }

    #[test]
    fn hostile_names_stay_inside_of_their_iri() {
        let converter = ImageToRdfConverter::new("http://example.org/");
        let mut image = create_test_image();
        image.id = "a> <b/c".to_string();
        let mut element = create_test_element();
        element.element_type = ElementType::Custom("X> <y".to_string());
        element.properties.insert("k> <v".into(), "w".into());
        let triples = converter.convert(&image, &[element]);
        let namespaces = crate::Namespaces::default();
        let text = crate::rdf_io::write(crate::RdfFormat::NTriples, &triples, &namespaces).unwrap();
        let read = crate::rdf_io::parse(crate::RdfFormat::NTriples, &text, None).unwrap();
        assert_eq!(read.len(), triples.len());
    }
}
